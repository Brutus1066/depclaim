//! Finding manifests, joining the names they share, and checking each name once.

use crate::http::Web;
use crate::manifest::{self, Dep, Ecosystem, Found};
use crate::registry::{self, Status};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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
const MAX_DEPTH: usize = 12;
const MAX_FILE: u64 = 64 * 1024 * 1024;
const THREADS: usize = 8;

/// Every manifest under `root`, or `root` itself when it is one.
pub fn files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let meta = std::fs::metadata(root).map_err(|e| format!("{}: {e}", root.display()))?;
    if meta.is_file() {
        return match manifest::kind(root) {
            Some(_) => Ok(vec![root.to_path_buf()]),
            None => Err(format!(
                "{}: not a file depclaim reads (package.json, requirements.txt, Gemfile, ...)",
                root.display()
            )),
        };
    }
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if depth < MAX_DEPTH && !SKIP.contains(&name.as_str()) {
                    stack.push((path, depth + 1));
                }
            } else if kind.is_file() && manifest::kind(&path).is_some() {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Reads files into one `Found`; names are shown relative to `base`.
pub fn read_files(paths: &[PathBuf], base: &Path, found: &mut Found) {
    for path in paths {
        let shown = path
            .strip_prefix(base)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let shown = if shown.is_empty() {
            path.file_name()
                .map_or(shown.clone(), |n| n.to_string_lossy().into())
        } else {
            shown
        };
        let too_big = std::fs::metadata(path)
            .map(|m| m.len() > MAX_FILE)
            .unwrap_or(false);
        if too_big {
            found.errors.push(format!("{shown}: too big to read"));
            continue;
        }
        match std::fs::read(path) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
                manifest::read(manifest::kind(path).unwrap_or(""), text, &shown, found);
            }
            Err(e) => found.errors.push(format!("{shown}: {e}")),
        }
    }
}

/// One name, with everything the files say about it.
#[derive(Clone, Debug)]
pub struct Name {
    pub ecosystem: Ecosystem,
    pub name: String,
    pub files: Vec<String>,
    /// Where a lock file or setting says it comes from, when not the public registry.
    pub private: Option<String>,
    /// Published under this name to a private registry.
    pub own: bool,
    /// An .npmrc sends its scope to a private registry.
    pub protected: Option<String>,
    /// A lock file shows it was downloaded from the public registry, so it
    /// is not asked about.
    pub locked_public: bool,
    /// Its private source serves public packages too: a mirror or proxy.
    pub mirror: bool,
    pub status: Status,
}

impl Name {
    pub fn claimable(&self) -> bool {
        self.status == Status::Claimable
    }

    /// Comes from a private registry, yet the public one has the name too.
    pub fn on_both(&self) -> bool {
        (self.private.is_some() || self.own) && !self.mirror && self.status == Status::Taken
    }
}

fn key(ecosystem: Ecosystem, name: &str) -> String {
    match ecosystem {
        Ecosystem::PyPI => manifest::normalize_pypi(name),
        Ecosystem::Packagist => name.to_ascii_lowercase(),
        Ecosystem::Npm | Ecosystem::RubyGems => name.to_string(),
    }
}

/// Joins the dependencies by name, leaving out packages that live in the
/// scanned folders and Python's own modules.
pub fn names(found: &Found) -> Vec<Name> {
    let mut by_name: BTreeMap<(Ecosystem, String), Name> = BTreeMap::new();
    for Dep {
        ecosystem,
        name,
        file,
        own,
        private,
        locked_public,
    } in &found.deps
    {
        let key = key(*ecosystem, name);
        if !own && found.local.contains(&(*ecosystem, key.clone())) {
            continue;
        }
        if *ecosystem == Ecosystem::PyPI && manifest::is_stdlib(&key) {
            continue;
        }
        let entry = by_name
            .entry((*ecosystem, key.clone()))
            .or_insert_with(|| Name {
                ecosystem: *ecosystem,
                name: key,
                files: Vec::new(),
                private: None,
                own: false,
                protected: None,
                locked_public: false,
                mirror: false,
                status: Status::Unknown("not checked".into()),
            });
        if !entry.files.contains(file) {
            entry.files.push(file.clone());
        }
        entry.own |= own;
        entry.locked_public |= locked_public;
        if entry.private.is_none() {
            entry.private.clone_from(private);
        }
    }
    let mut names: Vec<Name> = by_name.into_values().collect();
    for name in &mut names {
        if name.ecosystem != Ecosystem::Npm {
            continue;
        }
        let scope = name.name.split_once('/').map_or("", |(s, _)| s);
        name.protected = found
            .npm_scopes
            .get(scope)
            .filter(|_| !scope.is_empty())
            .cloned();
        if name.private.is_none() {
            name.private.clone_from(&name.protected);
        }
    }
    names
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
            count.1 += 1;
            if name.status == Status::Taken {
                count.0 += 1;
            }
        }
    }
    let mirrors: Vec<Mirror> = hosts
        .into_iter()
        .filter(|(_, (public, total))| *public >= MIRROR_MIN && public * 2 >= *total)
        .map(|((ecosystem, host), (public, total))| Mirror {
            ecosystem,
            host,
            public,
            total,
        })
        .collect();
    for name in names.iter_mut() {
        name.mirror = mirrors
            .iter()
            .any(|m| m.ecosystem == name.ecosystem && name.private.as_ref() == Some(&m.host));
    }
    mirrors
}

/// Whether a name needs asking about: lock files already show where most
/// packages came from.
fn needs_asking(name: &Name) -> bool {
    !name.locked_public || name.private.is_some() || name.own
}

/// Asks the registries about every name that needs it, a few at a time. A
/// registry that asks for a pause is not asked again in this run.
pub fn check_all(web: &dyn Web, names: &mut [Name]) {
    for name in names.iter_mut().filter(|n| !needs_asking(n)) {
        name.status = Status::Taken;
    }
    let next = Mutex::new(0usize);
    let results: Mutex<Vec<(usize, Status)>> = Mutex::new(Vec::new());
    let paused: Mutex<Vec<(crate::manifest::Ecosystem, String)>> = Mutex::new(Vec::new());
    let list: &[Name] = names;
    std::thread::scope(|scope| {
        for _ in 0..THREADS.min(list.len()) {
            scope.spawn(|| {
                loop {
                    let index = {
                        let mut next = next.lock().unwrap();
                        let index = *next;
                        *next += 1;
                        index
                    };
                    let Some(name) = list.get(index) else { break };
                    if !needs_asking(name) {
                        continue;
                    }
                    let pause = paused
                        .lock()
                        .unwrap()
                        .iter()
                        .find(|(e, _)| *e == name.ecosystem)
                        .map(|(_, why)| why.clone());
                    let status = match pause {
                        Some(why) => Status::Unknown(why),
                        None => registry::check(web, name.ecosystem, &name.name),
                    };
                    if let Status::Unknown(why) = &status
                        && why.contains("slow down")
                    {
                        paused.lock().unwrap().push((name.ecosystem, why.clone()));
                    }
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
    use crate::http::fake::Fake;

    #[test]
    fn a_project_folder_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("web/node_modules/react")).unwrap();
        std::fs::create_dir_all(root.join("packages/ui")).unwrap();
        std::fs::create_dir_all(root.join("api")).unwrap();
        std::fs::write(
            root.join("web/package.json"),
            r#"{"dependencies":{"react":"^19","@acme/ui":"^1","@acme/core":"^1","acme-utils":"1.0.0"}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("web/.npmrc"),
            "@acme:registry=https://npm.acme.internal/\n",
        )
        .unwrap();
        std::fs::write(
            root.join("web/node_modules/react/package.json"),
            r#"{"dependencies":{"x":"1"}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("packages/ui/package.json"),
            r#"{"name":"@acme/ui"}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("api/requirements.txt"),
            "json\nrequests\nAcme_ML\n",
        )
        .unwrap();

        let paths = files(root).unwrap();
        assert_eq!(paths.len(), 4, "{paths:?}");
        let mut found = Found::default();
        read_files(&paths, root, &mut found);
        let mut names = names(&found);
        let list: Vec<_> = names.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(
            list,
            ["@acme/core", "acme-utils", "react", "acme-ml", "requests"]
        );
        assert_eq!(names[0].protected.as_deref(), Some("npm.acme.internal"));

        let web = Fake::default();
        web.answer("https://registry.npmjs.org/@acme%2fcore", 404, "");
        web.answer("https://registry.npmjs.org/-/org/acme/", 404, "");
        web.answer("https://registry.npmjs.org/acme-utils", 404, "");
        web.answer("https://registry.npmjs.org/react", 200, "{}");
        web.answer("https://pypi.org/simple/acme-ml/", 404, "");
        web.answer("https://pypi.org/simple/requests/", 200, "{}");
        check_all(&web, &mut names);
        let claimable: Vec<_> = names
            .iter()
            .filter(|n| n.claimable())
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(claimable, ["@acme/core", "acme-utils", "acme-ml"]);
        assert_eq!(names[0].files, ["web/package.json"]);
    }

    #[test]
    fn a_host_serving_public_packages_is_a_mirror() {
        let mut names: Vec<Name> = (0..6)
            .map(|i| Name {
                ecosystem: Ecosystem::PyPI,
                name: format!("pkg-{i}"),
                files: vec![],
                private: Some("pypi.acme.internal".into()),
                own: false,
                protected: None,
                locked_public: false,
                mirror: false,
                status: if i < 5 {
                    Status::Taken
                } else {
                    Status::Claimable
                },
            })
            .collect();
        let mirrors = find_mirrors(&mut names);
        assert_eq!(
            (mirrors.len(), mirrors[0].public, mirrors[0].total),
            (1, 5, 6)
        );
        assert!(!names.iter().any(Name::on_both));
        assert!(names[5].claimable() && names[5].mirror);
        names.truncate(4);
        assert!(find_mirrors(&mut names).is_empty());
        assert!(names.iter().all(Name::on_both));
    }

    #[test]
    fn locked_names_are_not_asked_and_a_pause_stops_the_asking() {
        let mut found = Found::default();
        manifest::read(
            "yarn.lock",
            "lodash@^4:\n  resolved \"https://registry.yarnpkg.com/lodash/-/lodash-4.tgz\"\n",
            "yarn.lock",
            &mut found,
        );
        manifest::read(
            "package.json",
            &format!(
                r#"{{"dependencies":{{"lodash":"^4",{}}}}}"#,
                (0..40)
                    .map(|i| format!(r#""a-{i}":"1""#))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            "package.json",
            &mut found,
        );
        let mut names = names(&found);
        let web = Fake::default();
        web.answers.lock().unwrap().push((
            "https://registry.npmjs.org/".into(),
            Ok(crate::http::Reply {
                status: 429,
                retry_after: Some(578),
                ..Default::default()
            }),
        ));
        check_all(&web, &mut names);
        let asked = web.asked.lock().unwrap();
        // Only the requests already under way when the pause came.
        assert!(asked.len() <= THREADS, "{asked:?}");
        assert!(!asked.iter().any(|u| u.contains("lodash")));
        let lodash = names.iter().find(|n| n.name == "lodash").unwrap();
        assert_eq!(lodash.status, Status::Taken);
        let waiting = names
            .iter()
            .filter(|n| matches!(&n.status, Status::Unknown(why) if why.contains("10 minutes")));
        assert!(waiting.count() >= 40 - THREADS);
    }
}
