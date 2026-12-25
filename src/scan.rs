//! Finding manifests, joining the names they share, and checking each name once.

use crate::http::Web;
use crate::manifest::{self, Ecosystem, Found, Place, Source};
use crate::registry::{Registries, Status};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Folders that hold installed packages or build output, not your own manifests.
const SKIP: &[&str] = &[
    "node_modules",
    ".git",
    ".hg",
    ".svn",
    "vendor",
    "bower_components",
    "target",
    "dist",
    "build",
    "bin",
    "obj",
    ".venv",
    "venv",
    "env",
    "site-packages",
    "__pycache__",
    ".tox",
    ".nox",
    ".next",
    ".nuxt",
    ".cache",
    ".yarn",
    ".pnpm-store",
    "coverage",
];
const MAX_DEPTH: usize = 24;
const MAX_FILE: u64 = 64 * 1024 * 1024;
const THREADS: usize = 8;

struct Manifest {
    path: PathBuf,
    kind: manifest::Kind,
    place: Place,
}

/// Reads every manifest under `root`, or `root` itself when it is one, and
/// returns how many there were. `prefix` goes before the names shown.
pub fn folder(root: &Path, prefix: &str, found: &mut Found) -> usize {
    let is_file = match std::fs::metadata(root) {
        Ok(meta) => meta.is_file(),
        Err(e) => {
            found.errors.push(format!("{}: {e}", root.display()));
            return 0;
        }
    };
    let base = if is_file { root.parent().unwrap_or(Path::new("")) } else { root };
    let shown = |path: &Path| format!("{prefix}{}", path.strip_prefix(base).unwrap_or(path).to_string_lossy().replace('\\', "/"));
    let mut files = Vec::new();
    if is_file {
        match manifest::kind(root) {
            Some(kind) => files.push(Manifest { path: root.into(), kind, place: Place { file: shown(root), project: prefix.into() } }),
            None => {
                found.errors.push(format!("{}: not a file depclaim reads (package.json, requirements.txt, Gemfile, ...)", root.display()));
                return 0;
            }
        }
    }
    let mut folders = if is_file { vec![] } else { vec![(root.to_path_buf(), prefix.to_string(), 0)] };
    while let Some((folder, mut project, depth)) = folders.pop() {
        if folder.join(".git").exists() {
            project = shown(&folder);
        }
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) => {
                found.errors.push(format!("{}: {e}", shown(&folder)));
                continue;
            }
        };
        for entry in entries.flatten() {
            // Links are not followed: they can lead out of the folder, or in circles.
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if SKIP.contains(&name.as_str()) {
                    continue;
                }
                if depth == MAX_DEPTH {
                    found.errors.push(format!("{}: too deep, not looked at", shown(&path)));
                } else {
                    folders.push((path, project.clone(), depth + 1));
                }
            } else if let Some(kind) = manifest::kind(&path).filter(|_| kind.is_file()) {
                let place = Place { file: shown(&path), project: project.clone() };
                files.push(Manifest { path, kind, place });
            }
        }
    }
    files.sort_by(|a, b| a.place.cmp(&b.place));
    let mut seen: BTreeSet<PathBuf> = files.iter().filter_map(|f| f.path.canonicalize().ok()).collect();
    let top = base.canonicalize();
    let mut next = 0;
    while next < files.len() {
        let Manifest { path, kind, place } = &files[next];
        let (path, place) = (path.clone(), place.clone());
        next += 1;
        read_file(&path, *kind, place.clone(), found);
        // `-r other.txt`, but nothing outside the folder the user named: the
        // names in a file are sent to a registry.
        for include in std::mem::take(&mut found.includes) {
            let Ok(real) = path.with_file_name(include).canonicalize() else { continue };
            let is_inside = top.as_ref().is_ok_and(|top| real.starts_with(top));
            if is_inside && real.is_file() && seen.insert(real.clone()) {
                let file = format!(
                    "{prefix}{}",
                    real.strip_prefix(top.as_ref().unwrap_or(&real)).unwrap_or(&real).to_string_lossy().replace('\\', "/")
                );
                files.push(Manifest {
                    path: real,
                    kind: manifest::Kind::Requirements,
                    place: Place { file, project: place.project.clone() },
                });
            }
        }
    }
    files.len()
}

fn read_file(path: &Path, kind: manifest::Kind, place: Place, found: &mut Found) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_FILE) {
        found.errors.push(format!("{}: too big to read", place.file));
        return;
    }
    match std::fs::read(path) {
        Ok(bytes) => manifest::read(kind, &decode(&bytes), place, found),
        Err(e) => found.errors.push(format!("{}: {e}", place.file)),
    }
}

/// `pip freeze > requirements.txt` in older PowerShell writes UTF-16.
pub fn decode(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| unit(*c)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// One name, with everything the files say about it.
#[derive(Clone, Debug)]
pub struct Name {
    pub ecosystem: Ecosystem,
    pub name: String,
    pub files: Vec<String>,
    /// The host of the other registry it comes from.
    pub private: Option<String>,
    /// Published under this name to a private registry.
    pub own: bool,
    /// A setting takes it from this host only, in every place that uses it.
    pub protected: Option<String>,
    /// A lock file shows it was downloaded from the public registry.
    pub locked_public: bool,
    /// Its private source serves public packages too: a mirror or proxy.
    pub mirror: bool,
    pub status: Status,
}

impl Name {
    pub fn claimable(&self) -> bool {
        matches!(self.status, Status::Claimable(_))
    }

    /// Comes from a private registry, yet the public one has the name too.
    pub fn on_both(&self) -> bool {
        (self.private.is_some() || self.own) && !self.mirror && self.status == Status::Taken
    }

    /// Something to act on.
    pub fn is_finding(&self) -> bool {
        self.claimable() || self.on_both() || self.status == Status::Held
    }
}

/// Joins the dependencies by name. Left out are Python's own modules, and names
/// that a lock file next to them takes from git or a folder.
pub fn names(found: &Found, ignore: &[String]) -> Vec<Name> {
    let mut by_name: BTreeMap<(Ecosystem, String), Name> = BTreeMap::new();
    let mut unprotected = BTreeSet::new();
    // A package that lives in the same project comes from there, unless a lock
    // file says it was downloaded.
    let is_here = |d: &manifest::Dep, key: &str| {
        !d.own && d.source == Source::Unknown && found.local.contains(&(d.place.project.clone(), d.ecosystem, key.to_string()))
    };
    let mut deps: Vec<(String, bool, &manifest::Dep)> = Vec::new();
    for dep in &found.deps {
        let key = dep.ecosystem.key(&dep.name);
        let is_elsewhere = found.elsewhere.contains(&(dep.place.folder().to_string(), dep.ecosystem, key.clone()));
        let is_ignored = ignore.iter().any(|pattern| manifest::matches(pattern, &key));
        if is_elsewhere || is_ignored || dep.ecosystem == Ecosystem::PyPI && manifest::is_stdlib(&key) {
            continue;
        }
        let here = is_here(dep, &key);
        deps.push((key, here, dep));
    }
    // The ones that live here last: they count only where nothing else does.
    deps.sort_by_key(|(_, here, _)| *here);
    for (key, here, dep) in deps {
        let id = (dep.ecosystem, key.clone());
        if here && by_name.get(&id).is_some_and(|n| n.status != Status::Here) {
            continue;
        }
        let name = by_name.entry(id.clone()).or_insert_with(|| Name {
            ecosystem: dep.ecosystem,
            name: if dep.ecosystem == Ecosystem::NuGet { dep.name.clone() } else { key },
            files: Vec::new(),
            private: None,
            own: false,
            protected: None,
            locked_public: false,
            mirror: false,
            status: if here { Status::Here } else { Status::Unknown("not checked".into()) },
        });
        if !name.files.contains(&dep.place.file) {
            name.files.push(dep.place.file.clone());
        }
        name.own |= dep.own;
        match &dep.source {
            Source::Private(host) => name.private = name.private.take().or(Some(host.clone())),
            Source::Public => name.locked_public = true,
            Source::Unknown => {}
        }
        // The most exact setting wins, as it does in NuGet.
        let rules = found.rules.iter().filter(|r| r.fits(dep.ecosystem, &dep.name) && r.place.covers(&dep.place));
        match rules.max_by_key(|r| r.pattern.len()) {
            Some(rule) => name.protected = name.protected.take().or(Some(rule.host.clone())),
            None => {
                unprotected.insert(id);
            }
        }
    }
    for (id, name) in &mut by_name {
        name.private = name.private.take().or(name.protected.clone());
        if unprotected.contains(id) {
            name.protected = None;
        }
    }
    by_name.into_values().collect()
}

/// A private host is a mirror or proxy when most of what it serves is public
/// too. Its public names are then no news; the rest are what matters.
pub struct Mirror {
    pub ecosystem: Ecosystem,
    pub host: String,
    pub public: usize,
    pub total: usize,
}

const MIRROR_MIN: usize = 5;

pub fn find_mirrors(names: &mut [Name]) -> Vec<Mirror> {
    let mut hosts: BTreeMap<(Ecosystem, String), (usize, usize)> = BTreeMap::new();
    for name in names.iter() {
        if let Some(host) = &name.private {
            let count = hosts.entry((name.ecosystem, host.clone())).or_default();
            count.0 += usize::from(name.status == Status::Taken);
            count.1 += 1;
        }
    }
    let mirrors: Vec<Mirror> = hosts
        .into_iter()
        .filter(|(_, (public, total))| *public >= MIRROR_MIN && public * 2 >= *total)
        .map(|((ecosystem, host), (public, total))| Mirror { ecosystem, host, public, total })
        .collect();
    for name in names.iter_mut() {
        name.mirror = mirrors.iter().any(|m| m.ecosystem == name.ecosystem && name.private.as_ref() == Some(&m.host));
    }
    mirrors
}

/// Asks the registries about every name that needs it, a few at a time. A lock
/// file already shows where most packages came from; `every` asks about those
/// too. A registry that asks for a pause is not asked again in this run.
pub fn check(web: &dyn Web, names: &mut [Name], every: bool) {
    let mut ask = Vec::new();
    for (index, name) in names.iter_mut().enumerate() {
        if name.status == Status::Here {
        } else if name.locked_public && name.private.is_none() && !name.own && !every {
            name.status = Status::Taken;
        } else {
            ask.push(index);
        }
    }
    let registries = Registries::new(web);
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::new());
    let list: &[Name] = names;
    std::thread::scope(|scope| {
        for _ in 0..THREADS.min(ask.len()) {
            scope.spawn(|| {
                while let Some(&index) = ask.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let status = registries.check(list[index].ecosystem, &list[index].name);
                    results.lock().unwrap().push((index, status));
                }
            });
        }
    });
    for (index, status) in results.into_inner().unwrap() {
        names[index].status = status;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Reply;
    use crate::http::fake::Fake;
    use crate::manifest::{Kind, read};

    fn put(root: &Path, file: &str, text: &str) {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn list(names: &[Name]) -> Vec<&str> {
        names.iter().map(|n| n.name.as_str()).collect()
    }

    #[test]
    fn a_project_folder_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "package.json", r#"{"dependencies":{"react":"^19","@acme/ui":"^1","@acme/core":"^1","acme-utils":"1.0.0"}}"#);
        put(root, ".npmrc", "@acme:registry=https://npm.acme.internal/\n");
        put(root, "node_modules/react/package.json", r#"{"dependencies":{"x":"1"}}"#);
        put(root, "packages/ui/package.json", r#"{"name":"@acme/ui"}"#);
        put(root, "api/requirements.txt", "json\nrequests\n-r reqs-more.txt\n-r ../../outside.txt\n");
        put(root, "api/reqs-more.txt", "Acme_ML\n");

        let mut found = Found::default();
        assert_eq!(folder(root, "", &mut found), 5);
        assert!(found.errors.is_empty(), "{:?}", found.errors);
        let mut names = names(&found, &["requests".into()]);
        assert_eq!(list(&names), ["@acme/core", "@acme/ui", "acme-utils", "react", "acme-ml"]);
        assert_eq!(names[0].protected.as_deref(), Some("npm.acme.internal"));
        assert_eq!(names[4].files, ["api/reqs-more.txt"]);

        let web = Fake::default();
        web.answer("https://registry.npmjs.org/@acme%2fcore", 404, "");
        web.answer("https://registry.npmjs.org/-/org/acme/", 404, "");
        web.answer("https://registry.npmjs.org/acme-utils", 404, "");
        web.answer("https://registry.npmjs.org/acmeutils", 404, "");
        web.answer("https://registry.npmjs.org/react", 200, r#"{"dist-tags":{"latest":"19.0.0"}}"#);
        web.answer("https://pypi.org/simple/acme-ml/", 404, "");
        check(&web, &mut names, false);
        let claimable: Vec<_> = names.iter().filter(|n| n.claimable()).cloned().collect();
        assert_eq!(list(&claimable), ["@acme/core", "acme-utils", "acme-ml"]);
        assert_eq!(names[1].status, Status::Here);
    }

    /// A folder with many projects, where one holds the source of a private
    /// package and another one installs it.
    #[test]
    fn a_package_hides_its_name_only_in_its_own_project() {
        let dir = tempfile::tempdir().unwrap();
        for (file, text) in [
            ("lib/.git/HEAD", ""),
            ("lib/package.json", r#"{"name":"acme-utils"}"#),
            ("lib/.npmrc", "@acme:registry=https://npm.acme.internal/\n"),
            ("lib/example/package.json", r#"{"dependencies":{"acme-utils":"*"}}"#),
            ("shop/.git/HEAD", ""),
            ("shop/package.json", r#"{"dependencies":{"acme-utils":"^1","@acme/ui":"^1"}}"#),
        ] {
            put(dir.path(), file, text);
        }
        let mut found = Found::default();
        folder(dir.path(), "code/", &mut found);
        let names = names(&found, &[]);
        assert_eq!(list(&names), ["@acme/ui", "acme-utils"]);
        assert_eq!((&names[0].private, &names[0].protected), (&None, &None), "a setting of another project");
        assert_ne!(names[1].status, Status::Here);
        assert_eq!(names[1].files, ["code/shop/package.json"]);
    }

    fn found(files: &[(Kind, &str, &str)]) -> Found {
        let mut found = Found::default();
        for (kind, file, text) in files {
            read(*kind, text, Place { file: (*file).into(), project: String::new() }, &mut found);
        }
        found
    }

    #[test]
    fn a_scope_is_protected_only_when_every_user_is() {
        let found = found(&[
            (Kind::Npmrc, "web/.npmrc", "@acme:registry=https://npm.acme.internal/"),
            (Kind::PackageJson, "web/package.json", r#"{"dependencies":{"@acme/a":"1","@acme/b":"1"}}"#),
            (Kind::PackageJson, "jobs/package.json", r#"{"dependencies":{"@acme/b":"1"}}"#),
        ]);
        let names = names(&found, &[]);
        let host = Some("npm.acme.internal".to_string());
        assert_eq!((&names[0].private, &names[0].protected), (&host, &host));
        assert_eq!((&names[1].private, &names[1].protected), (&host, &None));
    }

    #[test]
    fn a_lock_file_that_uses_git_speaks_for_the_manifest_next_to_it() {
        let lock = r#"{"packages":[{"name":"acme/billing","dist":{"url":"https://api.github.com/repos/a/b/zipball/z"}}]}"#;
        let json = r#"{"require":{"acme/billing":"^1"}}"#;
        let files = [(Kind::ComposerLock, "a/composer.lock", lock), (Kind::ComposerJson, "a/composer.json", json)];
        assert!(names(&found(&files), &[]).is_empty());
        assert_eq!(names(&found(&[files[0], (Kind::ComposerJson, "b/composer.json", json)]), &[]).len(), 1);
    }

    #[test]
    fn a_host_serving_public_packages_is_a_mirror() {
        let lock: String = (0..6).map(|i| format!("p{i}@^1:\n  resolved \"https://npm.acme.internal/p{i}.tgz\"\n")).collect();
        let mut names = names(&found(&[(Kind::YarnLock, "yarn.lock", &lock)]), &[]);
        for (i, name) in names.iter_mut().enumerate() {
            name.status = if i < 5 { Status::Taken } else { Status::Claimable(None) };
        }
        let mirrors = find_mirrors(&mut names);
        assert_eq!((mirrors.len(), mirrors[0].public, mirrors[0].total), (1, 5, 6));
        assert!(!names.iter().any(Name::on_both));
        assert!(names[5].claimable() && names[5].mirror);
        names.truncate(4);
        assert!(find_mirrors(&mut names).is_empty());
        assert!(names.iter().all(Name::on_both));
    }

    #[test]
    fn locked_names_are_not_asked_and_a_pause_stops_the_asking() {
        let deps: String = (0..40).map(|i| format!(r#","a{i}":"1""#)).collect();
        let found = found(&[
            (Kind::YarnLock, "yarn.lock", "lodash@^4:\n  resolved \"https://registry.yarnpkg.com/lodash.tgz\"\n"),
            (Kind::PackageJson, "package.json", &format!(r#"{{"dependencies":{{"lodash":"^4"{deps}}}}}"#)),
        ]);
        let mut names = names(&found, &[]);
        let web = Fake::default();
        web.reply("https://registry.npmjs.org/", Reply { status: 429, retry_after: Some(578), ..Reply::default() });
        check(&web, &mut names, false);
        let asked = web.asked.lock().unwrap().clone();
        // Only the requests already under way when the pause came.
        assert!(asked.len() <= THREADS, "{asked:?}");
        assert!(!asked.iter().any(|u| u.contains("lodash")));
        assert_eq!(names.iter().find(|n| n.name == "lodash").unwrap().status, Status::Taken);
        let waiting = names.iter().filter(|n| matches!(&n.status, Status::Unknown(why) if why.contains("10 minutes")));
        assert!(waiting.count() >= 40 - THREADS);

        check(&web, &mut names, true);
        assert!(web.asked.lock().unwrap().iter().any(|u| u.contains("lodash")), "--every asks about it too");
    }

    #[test]
    fn text_in_other_encodings() {
        assert_eq!(decode(b"\xff\xfea\0b\0"), "ab");
        assert_eq!(decode(b"\xfe\xff\0a\0b"), "ab");
        assert_eq!(decode(b"\xef\xbb\xbfab"), "ab");
    }
}
