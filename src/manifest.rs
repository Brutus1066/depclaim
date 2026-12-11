//! Reading dependency names out of manifests and lock files.
//!
//! Everything that is not a plain registry name is left out: paths, git and
//! URL dependencies, workspace links. Those are never fetched from a public
//! registry, so nobody can claim them there.

use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ecosystem {
    Npm,
    PyPI,
    RubyGems,
    Packagist,
}

impl Ecosystem {
    pub fn label(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::PyPI => "PyPI",
            Self::RubyGems => "RubyGems",
            Self::Packagist => "Packagist",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dep {
    pub ecosystem: Ecosystem,
    pub name: String,
    pub file: String,
    /// A package's own name, which it is published under.
    pub own: bool,
    /// The host a lock file or publish setting says it comes from, when that
    /// is not the public registry.
    pub private: Option<String>,
    /// A lock file shows it was downloaded from the public registry.
    pub locked_public: bool,
}

#[derive(Debug, Default)]
pub struct Found {
    pub deps: Vec<Dep>,
    /// Settings that make confusion easier or harder, by file.
    pub notes: BTreeMap<String, Vec<String>>,
    /// `@scope` (or "" for the default) to the registry host an .npmrc sends it to.
    pub npm_scopes: BTreeMap<String, String>,
    /// Names of packages that live in the scanned folders themselves.
    pub local: BTreeSet<(Ecosystem, String)>,
    pub errors: Vec<String>,
}

impl Found {
    fn add(&mut self, ecosystem: Ecosystem, name: &str, file: &str, private: Option<String>) {
        self.push(ecosystem, name, file, private, false);
    }

    /// From a lock file, which says where the package was downloaded from:
    /// the public registry, unless `private` names another host.
    fn add_locked(
        &mut self,
        ecosystem: Ecosystem,
        name: &str,
        file: &str,
        private: Option<String>,
    ) {
        let public = private.is_none();
        self.push(ecosystem, name, file, private, public);
    }

    fn push(
        &mut self,
        ecosystem: Ecosystem,
        name: &str,
        file: &str,
        private: Option<String>,
        locked_public: bool,
    ) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.deps.push(Dep {
            ecosystem,
            name: name.to_string(),
            file: file.to_string(),
            own: false,
            private,
            locked_public,
        });
    }

    fn note(&mut self, file: &str, text: String) {
        let notes = self.notes.entry(file.to_string()).or_default();
        if !notes.contains(&text) {
            notes.push(text);
        }
    }
}

const PUBLIC_HOSTS: &[&str] = &[
    "registry.npmjs.org",
    "registry.yarnpkg.com",
    "registry.npmmirror.com",
    "registry.npm.taobao.org",
    "pypi.org",
    "pypi.python.org",
    "files.pythonhosted.org",
    "rubygems.org",
    "index.rubygems.org",
    "packagist.org",
    "repo.packagist.org",
];

/// The host of an address, when it is not a public registry.
pub fn private_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host
        .rsplit('@')
        .next()?
        .split(':')
        .next()?
        .to_ascii_lowercase();
    (!host.is_empty() && !PUBLIC_HOSTS.contains(&host.as_str())).then_some(host)
}

/// Which reader a file needs, by its name.
pub fn kind(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    Some(match name.as_str() {
        "package.json" => "package.json",
        "package-lock.json" | "npm-shrinkwrap.json" => "package-lock",
        "yarn.lock" => "yarn.lock",
        "pnpm-lock.yaml" => "pnpm-lock",
        ".npmrc" => ".npmrc",
        "pyproject.toml" => "pyproject",
        "pipfile" => "Pipfile",
        "pipfile.lock" => "Pipfile.lock",
        "poetry.lock" | "uv.lock" | "pdm.lock" => "python-lock",
        "gemfile" | "gems.rb" => "Gemfile",
        "gemfile.lock" | "gems.locked" => "Gemfile.lock",
        "composer.json" => "composer.json",
        "composer.lock" => "composer.lock",
        n if n.ends_with(".txt") && (n.contains("requirements") || n.contains("constraints")) => {
            "requirements"
        }
        _ => return None,
    })
}

/// Reads one file's text into `found`.
pub fn read(kind: &str, text: &str, file: &str, found: &mut Found) {
    let result = match kind {
        "package.json" => package_json(text, file, found),
        "package-lock" => package_lock(text, file, found),
        "yarn.lock" => {
            yarn_lock(text, file, found);
            Ok(())
        }
        "pnpm-lock" => {
            pnpm_lock(text, file, found);
            Ok(())
        }
        ".npmrc" => {
            npmrc(text, file, found);
            Ok(())
        }
        "requirements" => {
            requirements(text, file, found);
            Ok(())
        }
        "pyproject" => pyproject(text, file, found),
        "Pipfile" => pipfile(text, file, found),
        "Pipfile.lock" => pipfile_lock(text, file, found),
        "python-lock" => python_lock(text, file, found),
        "Gemfile" => {
            gemfile(text, file, found);
            Ok(())
        }
        "Gemfile.lock" => {
            gemfile_lock(text, file, found);
            Ok(())
        }
        "composer.json" => composer_json(text, file, found),
        "composer.lock" => composer_lock(text, file, found),
        _ => Ok(()),
    };
    if let Err(why) = result {
        found.errors.push(format!("{file}: {why}"));
    }
}

// ---------------------------------------------------------------- npm

static NPM_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:@[A-Za-z0-9~-][A-Za-z0-9._~-]*/)?[A-Za-z0-9~-][A-Za-z0-9._~-]*$").unwrap()
});

pub fn is_npm_name(name: &str) -> bool {
    name.len() <= 214 && NPM_NAME.is_match(name)
}

/// The registry name a dependency spec installs, or `None` when it comes
/// from somewhere else: a path, git, a URL, the workspace.
fn npm_target<'a>(name: &'a str, spec: &'a str) -> Option<&'a str> {
    let spec = spec.trim();
    if let Some(alias) = spec.strip_prefix("npm:") {
        // `npm:@scope/real@^1` installs `@scope/real`.
        let at = alias.get(1..)?.find('@').map_or(alias.len(), |i| i + 1);
        return Some(&alias[..at]);
    }
    let elsewhere = [
        "file:",
        "link:",
        "portal:",
        "workspace:",
        "git",
        "github:",
        "gitlab:",
        "bitbucket:",
        "gist:",
        "http:",
        "https:",
        "./",
        "../",
        "~/",
        "/",
        "patch:",
        "exec:",
        "catalog:",
    ];
    if elsewhere.iter().any(|p| spec.starts_with(p)) {
        return None;
    }
    // `owner/repo` and `owner/repo#tag` mean a GitHub repository.
    if !spec.starts_with('@') && spec.contains('/') {
        return None;
    }
    Some(name)
}

fn package_json(text: &str, file: &str, found: &mut Found) -> Result<(), String> {
    let json: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    if let Some(name) = json["name"].as_str().filter(|n| is_npm_name(n)) {
        found.local.insert((Ecosystem::Npm, name.to_string()));
        // Published to a private registry: its own name is what an attacker
        // would publish on npm.
        if let Some(registry) = json["publishConfig"]["registry"].as_str()
            && let Some(host) = private_host(registry)
        {
            found.deps.push(Dep {
                ecosystem: Ecosystem::Npm,
                name: name.to_string(),
                file: file.to_string(),
                own: true,
                private: Some(host),
                locked_public: false,
            });
        }
    }
    for field in [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ] {
        let Some(deps) = json[field].as_object() else {
            continue;
        };
        for (name, spec) in deps {
            let spec = spec.as_str().unwrap_or("");
            if let Some(target) = npm_target(name, spec).filter(|t| is_npm_name(t)) {
                found.add(Ecosystem::Npm, target, file, None);
            }
        }
    }
    Ok(())
}

/// `quiet` lock files (pnpm) write no address for the default registry.
fn lock_entry(found: &mut Found, name: &str, resolved: Option<&str>, file: &str, quiet: bool) {
    if !is_npm_name(name) {
        return;
    }
    match resolved {
        // Installed from a folder or a link: nothing to claim.
        Some(r) if !r.starts_with("http") => {}
        Some(r) if r.contains("codeload.github.com") || r.contains("github.com/") => {}
        Some(r) => found.add_locked(Ecosystem::Npm, name, file, private_host(r)),
        None if quiet => found.add_locked(Ecosystem::Npm, name, file, None),
        None => found.add(Ecosystem::Npm, name, file, None),
    }
}

fn package_lock(text: &str, file: &str, found: &mut Found) -> Result<(), String> {
    let json: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    if let Some(packages) = json["packages"].as_object() {
        for (key, entry) in packages {
            if key.is_empty() || entry["link"].as_bool() == Some(true) {
                continue;
            }
            let Some(at) = key.rfind("node_modules/") else {
                // A workspace folder: its package lives here.
                if let Some(name) = entry["name"].as_str() {
                    found.local.insert((Ecosystem::Npm, name.to_string()));
                }
                continue;
            };
            let name = entry["name"]
                .as_str()
                .unwrap_or(&key[at + "node_modules/".len()..]);
            lock_entry(found, name, entry["resolved"].as_str(), file, false);
        }
        return Ok(());
    }
    // Lock files before npm 7.
    fn walk(deps: &Value, file: &str, found: &mut Found) {
        let Some(deps) = deps.as_object() else { return };
        for (name, entry) in deps {
            let version = entry["version"].as_str().unwrap_or("");
            if !version.starts_with("file:") {
                lock_entry(found, name, entry["resolved"].as_str(), file, false);
            }
            walk(&entry["dependencies"], file, found);
        }
    }
    walk(&json["dependencies"], file, found);
    Ok(())
}

/// The name in `@scope/name@^1.0.0` or `name@npm:1.0.0`.
fn spec_name(spec: &str) -> Option<&str> {
    let spec = spec.trim().trim_matches('"');
    let at = spec.get(1..)?.find('@')? + 1;
    let protocol = &spec[at + 1..];
    // `alias@npm:real@^1` installs `real`.
    if let Some(real) = protocol.strip_prefix("npm:")
        && real.get(1..).is_some_and(|r| r.contains('@'))
    {
        return spec_name(real);
    }
    let local = [
        "workspace:",
        "file:",
        "link:",
        "portal:",
        "patch:",
        "exec:",
        "git",
        "http",
    ];
    if local.iter().any(|p| protocol.starts_with(p)) {
        return None;
    }
    Some(&spec[..at])
}

fn yarn_lock(text: &str, file: &str, found: &mut Found) {
    let mut names: Vec<String> = Vec::new();
    let mut resolved: Option<String> = None;
    let flush = |names: &mut Vec<String>, resolved: &mut Option<String>, found: &mut Found| {
        for name in names.drain(..) {
            lock_entry(found, &name, resolved.as_deref(), file, false);
        }
        *resolved = None;
    };
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(' ') && line.ends_with(':') {
            flush(&mut names, &mut resolved, found);
            let header = &line[..line.len() - 1];
            if header == "__metadata" {
                continue;
            }
            for spec in header.split(", ") {
                if let Some(name) = spec_name(spec) {
                    let name = name.to_string();
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
            }
        } else if let Some(url) = line.trim().strip_prefix("resolved ") {
            resolved = Some(url.trim_matches('"').to_string());
        }
    }
    flush(&mut names, &mut resolved, found);
}

static PNPM_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^  ['"]?/?(@?[^@\s'"(]+)[@/][^\s]*?['"]?:\s*$"#).unwrap());

fn pnpm_lock(text: &str, file: &str, found: &mut Found) {
    let mut in_packages = false;
    let mut current: Option<String> = None;
    let mut tarball: Option<String> = None;
    let flush = |name: &mut Option<String>, tarball: &mut Option<String>, found: &mut Found| {
        if let Some(name) = name.take() {
            lock_entry(found, &name, tarball.as_deref(), file, true);
        }
        *tarball = None;
    };
    for line in text.lines() {
        if !line.starts_with(' ') && !line.is_empty() {
            flush(&mut current, &mut tarball, found);
            in_packages = line.trim_end() == "packages:";
            continue;
        }
        if !in_packages {
            continue;
        }
        if let Some(captures) = PNPM_KEY.captures(line) {
            flush(&mut current, &mut tarball, found);
            let mut name = captures[1].to_string();
            // pnpm 5 wrote `/@scope/name/1.0.0`: the version is the last part.
            if name.starts_with('@') && name.matches('/').count() > 1 {
                name = name
                    .rsplit_once('/')
                    .map_or(name.clone(), |(n, _)| n.to_string());
            }
            current = Some(name);
        } else if let Some(at) = line.find("tarball:") {
            let url = line[at + 8..].trim().trim_end_matches('}').trim();
            tarball = Some(url.trim_matches(['"', '\'']).to_string());
        }
    }
    flush(&mut current, &mut tarball, found);
}

fn npmrc(text: &str, file: &str, found: &mut Found) {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with(['#', ';']) {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim().trim_matches('"'));
        let scope = if key == "registry" {
            ""
        } else if let Some(scope) = key.strip_suffix(":registry") {
            scope
        } else {
            continue;
        };
        if let Some(host) = private_host(value) {
            found.npm_scopes.insert(scope.to_string(), host.clone());
            if scope.is_empty() {
                found.note(
                    file,
                    format!(
                        "every package comes from {host}; if it also serves npm's packages, \
                         a name claimed on npm can win"
                    ),
                );
            }
        }
    }
}

// ---------------------------------------------------------------- Python

static PEP508: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*([A-Za-z0-9][A-Za-z0-9._-]*)").unwrap());

/// `requests[socks] >= 2 ; python_version < "3.8"` names `requests`. Direct
/// URL references (`name @ https://...`) come from elsewhere.
fn pep508(text: &str) -> Option<&str> {
    let name = PEP508.captures(text)?.get(1)?.as_str();
    let rest = text.trim_start()[name.len()..].trim_start();
    let rest = rest.strip_prefix('[').map_or(rest, |r| {
        r.split_once(']')
            .map_or("", |(_, after)| after.trim_start())
    });
    (!rest.starts_with('@')).then_some(name)
}

fn requirements(text: &str, file: &str, found: &mut Found) {
    let mut extra = false;
    let mut index = None;
    for line in text.lines() {
        let line = line.split(" #").next().unwrap_or("").trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('-') {
            let mut words = line.split(|c: char| c.is_whitespace() || c == '=');
            let option = words.next().unwrap_or("");
            let value = words.find(|w| !w.is_empty()).unwrap_or("");
            match option {
                "--extra-index-url" => extra = true,
                "-i" | "--index-url" => index = private_host(value),
                _ => {}
            }
            continue;
        }
        if line.contains("://") || line.starts_with(['.', '/', '~']) || line.starts_with("git+") {
            continue;
        }
        if let Some(name) = pep508(line) {
            found.add(Ecosystem::PyPI, name, file, None);
        }
    }
    if extra {
        found.note(
            file,
            "--extra-index-url makes pip take the highest version from any index, PyPI included"
                .into(),
        );
    } else if let Some(host) = index {
        found.note(
            file,
            format!("--index-url sends pip to {host} alone, which protects these installs"),
        );
    }
}

fn toml_doc(text: &str) -> Result<toml::Table, String> {
    text.parse::<toml::Table>()
        .map_err(|e| format!("not valid TOML: {}", e.message()))
}

fn pyproject(text: &str, file: &str, found: &mut Found) -> Result<(), String> {
    let doc = toml_doc(text)?;
    let mut strings: Vec<&str> = Vec::new();
    fn list(v: Option<&toml::Value>) -> Vec<&str> {
        v.and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|s| s.as_str()).collect())
            .unwrap_or_default()
    }
    let project = doc.get("project");
    if let Some(project) = project {
        if let Some(name) = project.get("name").and_then(|n| n.as_str()) {
            found.local.insert((Ecosystem::PyPI, normalize_pypi(name)));
        }
        strings.extend(list(project.get("dependencies")));
        if let Some(optional) = project
            .get("optional-dependencies")
            .and_then(|o| o.as_table())
        {
            for value in optional.values() {
                strings.extend(list(Some(value)));
            }
        }
    }
    if let Some(groups) = doc.get("dependency-groups").and_then(|g| g.as_table()) {
        for value in groups.values() {
            strings.extend(list(Some(value)));
        }
    }
    for text in strings {
        if let Some(name) = pep508(text) {
            found.add(Ecosystem::PyPI, name, file, None);
        }
    }
    let poetry = doc.get("tool").and_then(|t| t.get("poetry"));
    if let Some(poetry) = poetry {
        if let Some(name) = poetry.get("name").and_then(|n| n.as_str()) {
            found.local.insert((Ecosystem::PyPI, normalize_pypi(name)));
        }
        let mut tables = vec![poetry.get("dependencies"), poetry.get("dev-dependencies")];
        if let Some(groups) = poetry.get("group").and_then(|g| g.as_table()) {
            tables.extend(groups.values().map(|g| g.get("dependencies")));
        }
        let sources = poetry.get("source").and_then(|s| s.as_array());
        let private_source = |name: &str| {
            sources?
                .iter()
                .find(|s| s.get("name").and_then(|n| n.as_str()) == Some(name))
                .and_then(|s| s.get("url"))
                .and_then(|u| u.as_str())
                .and_then(private_host)
        };
        for table in tables.into_iter().flatten().filter_map(|t| t.as_table()) {
            for (name, spec) in table {
                if name == "python" {
                    continue;
                }
                let elsewhere = ["path", "git", "url", "file"]
                    .iter()
                    .any(|k| spec.get(k).is_some());
                if elsewhere {
                    continue;
                }
                let source = spec.get("source").and_then(|s| s.as_str());
                found.add(Ecosystem::PyPI, name, file, source.and_then(private_source));
            }
        }
        if let Some(sources) = sources {
            let supplemental = sources.iter().any(|s| {
                matches!(
                    s.get("priority").and_then(|p| p.as_str()),
                    Some("supplemental" | "secondary")
                )
            });
            if supplemental {
                found.note(
                    file,
                    "a supplemental Poetry source is searched after PyPI, so a name claimed on PyPI wins"
                        .into(),
                );
            }
        }
    }
    Ok(())
}

fn pipfile(text: &str, file: &str, found: &mut Found) -> Result<(), String> {
    let doc = toml_doc(text)?;
    let sources: Vec<(String, String)> = doc
        .get("source")
        .and_then(|s| s.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let name = s.get("name")?.as_str()?.to_string();
                    let url = s.get("url")?.as_str()?.to_string();
                    Some((name, url))
                })
                .collect()
        })
        .unwrap_or_default();
    if sources.len() > 1 {
        found.note(
            file,
            format!(
                "{} package sources; a package without index = \"...\" can come from any of them",
                sources.len()
            ),
        );
    }
    for section in ["packages", "dev-packages"] {
        let Some(table) = doc.get(section).and_then(|t| t.as_table()) else {
            continue;
        };
        for (name, spec) in table {
            let elsewhere = ["path", "git", "file", "editable"]
                .iter()
                .any(|k| spec.get(k).is_some());
            if elsewhere {
                continue;
            }
            let index = spec.get("index").and_then(|i| i.as_str());
            let private = index.and_then(|i| {
                sources
                    .iter()
                    .find(|(n, _)| n == i)
                    .and_then(|(_, url)| private_host(url))
            });
            found.add(Ecosystem::PyPI, name, file, private);
        }
    }
    Ok(())
}

fn pipfile_lock(text: &str, file: &str, found: &mut Found) -> Result<(), String> {
    let json: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    let sources = json["_meta"]["sources"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for section in ["default", "develop"] {
        let Some(table) = json[section].as_object() else {
            continue;
        };
        for (name, spec) in table {
            if spec.get("path").is_some() || spec.get("git").is_some() || spec.get("file").is_some()
            {
                continue;
            }
            let private = spec["index"].as_str().and_then(|i| {
                sources
                    .iter()
                    .find(|s| s["name"].as_str() == Some(i))
                    .and_then(|s| s["url"].as_str())
                    .and_then(private_host)
            });
            found.add_locked(Ecosystem::PyPI, name, file, private);
        }
    }
    Ok(())
}

/// poetry.lock, uv.lock and pdm.lock: a list of `[[package]]` tables.
fn python_lock(text: &str, file: &str, found: &mut Found) -> Result<(), String> {
    let doc = toml_doc(text)?;
    let Some(packages) = doc.get("package").and_then(|p| p.as_array()) else {
        return Ok(());
    };
    for package in packages {
        let Some(name) = package.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        let source = package.get("source").and_then(|s| s.as_table());
        let private = match source {
            None => None,
            Some(source) => {
                // uv: { registry = "..." }, or a project folder, git, a file.
                if let Some(registry) = source.get("registry").and_then(|r| r.as_str()) {
                    private_host(registry)
                } else if ["editable", "virtual"]
                    .iter()
                    .any(|k| source.contains_key(*k))
                {
                    found.local.insert((Ecosystem::PyPI, normalize_pypi(name)));
                    continue;
                } else if ["git", "path", "directory", "url"]
                    .iter()
                    .any(|k| source.contains_key(*k))
                    && !source.contains_key("type")
                {
                    continue;
                } else {
                    // Poetry: { type = "legacy", url = "...", reference = "..." }.
                    match source.get("type").and_then(|t| t.as_str()) {
                        Some("legacy") => source
                            .get("url")
                            .and_then(|u| u.as_str())
                            .and_then(private_host),
                        Some(_) => continue,
                        None => None,
                    }
                }
            }
        };
        found.add_locked(Ecosystem::PyPI, name, file, private);
    }
    Ok(())
}

/// PyPI treats `Foo_Bar`, `foo-bar` and `foo.bar` as one name.
pub fn normalize_pypi(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.trim().chars() {
        if matches!(c, '-' | '_' | '.') {
            dash = true;
        } else {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

const STDLIB: &str = include_str!("stdlib.txt");

/// Standard library modules that people list by mistake. PyPI refuses to
/// register most of these names, so they are no risk.
pub fn is_stdlib(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    STDLIB.split_whitespace().any(|m| m == name)
}

// ---------------------------------------------------------------- Ruby

static GEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\s*gem\s*\(?\s*['"]([A-Za-z0-9._-]+)['"]"#).unwrap());
static SOURCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\s*source\s*\(?\s*['"]([^'"]+)['"]\s*\)?\s*(do)?"#).unwrap());

fn gemfile(text: &str, file: &str, found: &mut Found) {
    let mut block: Vec<Option<String>> = Vec::new();
    let mut global_sources = 0;
    // A call can go on over lines that end in a comma.
    let mut statements: Vec<String> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        let code = line.split('#').next().unwrap_or("").trim_end();
        match statements.last_mut() {
            Some(last) if open => {
                last.push(' ');
                last.push_str(code.trim());
            }
            _ => statements.push(code.to_string()),
        }
        open = code.ends_with(',') || code.ends_with('(');
    }
    for code in &statements {
        let code = code.as_str();
        if let Some(captures) = SOURCE.captures(code) {
            if captures.get(2).is_some() {
                block.push(private_host(&captures[1]));
                continue;
            }
            global_sources += 1;
        }
        let opens = [" do", " do |"]
            .iter()
            .any(|d| code.trim_end().ends_with(d) || code.contains(" do |"));
        if opens {
            // `group :test do` and similar blocks keep the source around them.
            block.push(block.last().cloned().flatten());
            continue;
        }
        if code.trim() == "end" {
            block.pop();
            continue;
        }
        if let Some(captures) = GEM.captures(code) {
            let elsewhere = [
                "path:", "git:", "github:", ":path", ":git", ":github", "source:",
            ]
            .iter()
            .any(|k| code.contains(k));
            if !elsewhere {
                found.add(
                    Ecosystem::RubyGems,
                    &captures[1],
                    file,
                    block.last().cloned().flatten(),
                );
            }
        }
    }
    if global_sources > 1 {
        found.note(
            file,
            format!(
                "{global_sources} global sources; Bundler may take a gem from any of them \
                 (use a source block for private gems)"
            ),
        );
    }
}

fn gemfile_lock(text: &str, file: &str, found: &mut Found) {
    let mut section = "";
    let mut remote: Option<String> = None;
    for line in text.lines() {
        if !line.starts_with(' ') {
            section = line.trim();
            remote = None;
            continue;
        }
        if section != "GEM" {
            continue;
        }
        if let Some(url) = line.trim().strip_prefix("remote:") {
            remote = private_host(url.trim());
        } else if line.starts_with("    ") && !line.starts_with("     ") {
            let name = line.trim().split(' ').next().unwrap_or("");
            found.add_locked(Ecosystem::RubyGems, name, file, remote.clone());
        }
    }
}

// ---------------------------------------------------------------- Composer

fn is_platform(name: &str) -> bool {
    !name.contains('/')
        || name == "php"
        || ["ext-", "lib-", "composer-", "php-"]
            .iter()
            .any(|p| name.starts_with(p))
}

fn composer_json(text: &str, file: &str, found: &mut Found) -> Result<(), String> {
    let json: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    if let Some(name) = json["name"].as_str() {
        found
            .local
            .insert((Ecosystem::Packagist, name.to_ascii_lowercase()));
    }
    for field in ["require", "require-dev"] {
        if let Some(deps) = json[field].as_object() {
            for name in deps.keys().filter(|n| !is_platform(n)) {
                found.add(Ecosystem::Packagist, &name.to_ascii_lowercase(), file, None);
            }
        }
    }
    let repositories: Vec<&Value> = match &json["repositories"] {
        Value::Array(list) => list.iter().collect(),
        Value::Object(map) => map.values().collect(),
        _ => Vec::new(),
    };
    let private = repositories.iter().any(|r| {
        r["type"].as_str() == Some("composer")
            && r["url"].as_str().and_then(private_host).is_some()
            && r["canonical"].as_bool() == Some(false)
    });
    if private {
        found.note(
            file,
            "a repository with \"canonical\": false lets Packagist offer the same names too".into(),
        );
    }
    Ok(())
}

fn composer_lock(text: &str, file: &str, found: &mut Found) -> Result<(), String> {
    let json: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    for field in ["packages", "packages-dev"] {
        let Some(list) = json[field].as_array() else {
            continue;
        };
        for package in list {
            let Some(name) = package["name"].as_str().filter(|n| !is_platform(n)) else {
                continue;
            };
            if package["dist"]["type"].as_str() == Some("path") {
                continue;
            }
            // Packages from Packagist report downloads back to it.
            let from_packagist = package["notification-url"]
                .as_str()
                .is_some_and(|u| u.contains("packagist.org"));
            let name = name.to_ascii_lowercase();
            if from_packagist {
                found.add_locked(Ecosystem::Packagist, &name, file, None);
                continue;
            }
            let url = package["dist"]["url"]
                .as_str()
                .or(package["source"]["url"].as_str());
            let host = url.and_then(private_host);
            // Straight from a git host: a VCS repository, which Packagist cannot override.
            let vcs = host.as_deref().is_some_and(|h| {
                ["github.com", "gitlab.com", "bitbucket.org"]
                    .iter()
                    .any(|g| h == *g || h.ends_with(&format!(".{g}")))
            });
            if !vcs {
                found.add(Ecosystem::Packagist, &name, file, host);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(found: &Found) -> Vec<String> {
        let mut all: Vec<String> = found
            .deps
            .iter()
            .map(|d| match &d.private {
                Some(host) => format!("{} <{host}>", d.name),
                None => d.name.clone(),
            })
            .collect();
        all.sort();
        all.dedup();
        all
    }

    fn one(kind: &str, text: &str) -> Found {
        let mut found = Found::default();
        read(kind, text, "f", &mut found);
        assert!(found.errors.is_empty(), "{:?}", found.errors);
        found
    }

    #[test]
    fn package_json_names_only_what_a_registry_serves() {
        let found = one(
            "package.json",
            r#"{"name":"@acme/app","publishConfig":{"registry":"https://npm.acme.internal/"},
               "dependencies":{"react":"^19","@acme/ui":"1.2.0","local":"file:../local",
                 "ws":"workspace:*","gh":"acme/repo#main","alias":"npm:@acme/real@^2",
                 "tar":"https://x.example/t.tgz"},
               "devDependencies":{"@types/node":"*"}}"#,
        );
        assert_eq!(
            names(&found),
            [
                "@acme/app <npm.acme.internal>",
                "@acme/real",
                "@acme/ui",
                "@types/node",
                "react"
            ]
        );
        assert!(found.deps.iter().any(|d| d.own));
        assert!(found.local.contains(&(Ecosystem::Npm, "@acme/app".into())));
    }

    #[test]
    fn npm_lock_files_say_where_each_package_came_from() {
        let lock = one(
            "package-lock",
            r#"{"lockfileVersion":3,"packages":{"":{},
              "packages/ui":{"name":"@acme/ui"},
              "node_modules/@acme/ui":{"link":true},
              "node_modules/@acme/core":{"resolved":"https://npm.acme.internal/@acme/core/-/core-1.0.0.tgz"},
              "node_modules/a/node_modules/left-pad":{"resolved":"https://registry.npmjs.org/left-pad/-/left-pad-1.0.0.tgz"},
              "node_modules/mine":{"resolved":"file:../mine"}}}"#,
        );
        assert_eq!(names(&lock), ["@acme/core <npm.acme.internal>", "left-pad"]);
        assert!(lock.local.contains(&(Ecosystem::Npm, "@acme/ui".into())));

        let yarn = one(
            "yarn.lock",
            "# yarn lockfile v1\n\n\"@acme/core@^1.0.0\", \"@acme/core@^1.1.0\":\n  version \"1.1.0\"\n  resolved \"https://npm.acme.internal/core.tgz\"\n\nlodash@^4:\n  version \"4.17.21\"\n  resolved \"https://registry.yarnpkg.com/lodash/-/lodash-4.17.21.tgz\"\n\n\"app@workspace:.\":\n  version: 0.0.0\n",
        );
        assert_eq!(names(&yarn), ["@acme/core <npm.acme.internal>", "lodash"]);
        let alias = one(
            "yarn.lock",
            "\"mermaid-v11@npm:mermaid@11.16.1\":\n  version \"11.16.1\"\n\n\"lodash@npm:^4\":\n  version: 4\n",
        );
        assert_eq!(names(&alias), ["lodash", "mermaid"]);

        let pnpm = one(
            "pnpm-lock",
            "lockfileVersion: '9.0'\n\nimporters:\n  .:\n    dependencies: {}\n\npackages:\n\n  '@acme/core@1.0.0':\n    resolution: {integrity: sha512-x, tarball: https://npm.acme.internal/core.tgz}\n\n  lodash@4.17.21:\n    resolution: {integrity: sha512-y}\n\n  /@old/pkg/2.0.0:\n    resolution: {integrity: sha512-z}\n\nsnapshots:\n\n  lodash@4.17.21: {}\n",
        );
        assert_eq!(
            names(&pnpm),
            ["@acme/core <npm.acme.internal>", "@old/pkg", "lodash"]
        );
    }

    #[test]
    fn npmrc_scopes_are_recorded() {
        let found = one(
            ".npmrc",
            "@acme:registry=https://npm.acme.internal/\n//npm.acme.internal/:_authToken=${TOKEN}\n",
        );
        assert_eq!(found.npm_scopes["@acme"], "npm.acme.internal");
    }

    #[test]
    fn requirements_skip_options_urls_and_paths() {
        let found = one(
            "requirements",
            "--extra-index-url https://pypi.acme.internal/simple\nrequests[socks]>=2 ; python_version>'3'\nAcme_Core==1.0  # internal\n-e ./local\ngit+https://x/y.git\nname @ https://x.example/n.whl\n./wheel.whl\n",
        );
        assert_eq!(names(&found), ["Acme_Core", "requests"]);
        assert!(found.notes["f"][0].contains("--extra-index-url"));
        assert_eq!(normalize_pypi("Acme_Core..x"), "acme-core-x");
        assert!(is_stdlib("asyncio") && !is_stdlib("requests"));
    }

    #[test]
    fn pyproject_reads_pep621_and_poetry() {
        let found = one(
            "pyproject",
            r#"[project]
name = "acme-app"
dependencies = ["httpx>=0.27", "acme-core"]
[project.optional-dependencies]
dev = ["pytest"]
[tool.poetry.dependencies]
python = "^3.12"
acme-ml = { version = "^1", source = "acme" }
local = { path = "../local" }
[[tool.poetry.source]]
name = "acme"
url = "https://pypi.acme.internal/simple"
priority = "supplemental"
"#,
        );
        assert_eq!(
            names(&found),
            [
                "acme-core",
                "acme-ml <pypi.acme.internal>",
                "httpx",
                "pytest"
            ]
        );
        assert!(found.notes["f"][0].contains("supplemental"));
    }

    #[test]
    fn gemfiles_know_source_blocks() {
        let found = one(
            "Gemfile",
            "source 'https://rubygems.org'\ngem 'rails', '~> 8'\nsource 'https://gems.acme.internal' do\n  gem 'acme-auth'\nend\ngroup :test do\n  gem 'rspec'\nend\ngem 'local', path: '../local'\ngem 'vendored',\n  path: 'vendor/gems/vendored',\n  require: 'vendored'\n",
        );
        assert_eq!(
            names(&found),
            ["acme-auth <gems.acme.internal>", "rails", "rspec"]
        );
        let lock = one(
            "Gemfile.lock",
            "GEM\n  remote: https://gems.acme.internal/\n  specs:\n    acme-auth (1.0)\n      rails (>= 7)\n\nGEM\n  remote: https://rubygems.org/\n  specs:\n    rails (8.0.0)\n\nPLATFORMS\n  ruby\n",
        );
        assert_eq!(names(&lock), ["acme-auth <gems.acme.internal>", "rails"]);
    }

    #[test]
    fn python_lock_files() {
        let poetry = one(
            "python-lock",
            "[[package]]\nname = \"httpx\"\n\n[[package]]\nname = \"acme-ml\"\n[package.source]\ntype = \"legacy\"\nurl = \"https://pypi.acme.internal/simple\"\nreference = \"acme\"\n\n[[package]]\nname = \"mine\"\n[package.source]\ntype = \"directory\"\nurl = \"../mine\"\n",
        );
        assert_eq!(names(&poetry), ["acme-ml <pypi.acme.internal>", "httpx"]);
        let uv = one(
            "python-lock",
            "[[package]]\nname = \"app\"\nsource = { editable = \".\" }\n\n[[package]]\nname = \"rich\"\nsource = { registry = \"https://pypi.org/simple\" }\n\n[[package]]\nname = \"acme-core\"\nsource = { registry = \"https://pypi.acme.internal/simple\" }\n\n[[package]]\nname = \"tool\"\nsource = { git = \"https://x/y\" }\n",
        );
        assert_eq!(names(&uv), ["acme-core <pypi.acme.internal>", "rich"]);
        assert!(uv.local.contains(&(Ecosystem::PyPI, "app".into())));
    }

    #[test]
    fn composer_skips_platform_packages() {
        let found = one(
            "composer.json",
            r#"{"name":"acme/app","require":{"php":">=8.2","ext-json":"*","laravel/framework":"^11","acme/billing":"^1"}}"#,
        );
        assert_eq!(names(&found), ["acme/billing", "laravel/framework"]);
        let lock = one(
            "composer.lock",
            r#"{"packages":[{"name":"acme/billing","dist":{"url":"https://repo.acme.internal/dist/billing.zip"}},
              {"name":"monolog/monolog","notification-url":"https://packagist.org/downloads/","dist":{"url":"https://api.github.com/repos/x/y/zipball/z"}}]}"#,
        );
        assert_eq!(
            names(&lock),
            ["acme/billing <repo.acme.internal>", "monolog/monolog"]
        );
    }
}
