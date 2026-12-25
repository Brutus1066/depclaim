//! Reading dependency names out of manifests and lock files.
//!
//! Everything that is not a plain registry name is left out: paths, git and
//! URL dependencies, workspace links. Those are never fetched from a public
//! registry, so nobody can claim them there.

mod npm;
mod nuget;
mod php;
mod python;
mod ruby;

pub use python::{is_stdlib, normalize as normalize_pypi};

use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ecosystem {
    Npm,
    PyPI,
    RubyGems,
    Packagist,
    NuGet,
}

impl Ecosystem {
    pub fn label(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::PyPI => "PyPI",
            Self::RubyGems => "RubyGems",
            Self::Packagist => "Packagist",
            Self::NuGet => "NuGet",
        }
    }

    /// The form in which the registry compares names.
    pub fn key(self, name: &str) -> String {
        match self {
            Self::PyPI => normalize_pypi(name),
            Self::Packagist | Self::NuGet => name.to_ascii_lowercase(),
            Self::Npm | Self::RubyGems => name.to_string(),
        }
    }

    /// Whether the registry could have a package with this name. Names go into
    /// web addresses, so nothing else may pass.
    pub fn accepts(self, name: &str) -> bool {
        static NPM: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^(?:@[A-Za-z0-9~-][A-Za-z0-9._~-]*/)?[A-Za-z0-9~_-][A-Za-z0-9._~-]*$").unwrap());
        static PLAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9._-]*$").unwrap());
        static VENDOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]*/[A-Za-z0-9][A-Za-z0-9._-]*$").unwrap());
        let shape = match self {
            Self::Npm => &NPM,
            Self::PyPI | Self::RubyGems | Self::NuGet => &PLAIN,
            Self::Packagist => &VENDOR,
        };
        name.len() <= 214 && shape.is_match(name)
    }
}

/// What a file says about where a package comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// Nothing.
    Unknown,
    /// A lock file shows it was downloaded from the public registry.
    Public,
    /// The host of another registry.
    Private(String),
}

/// A file that is being read.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    /// As shown to the user, with `/` between folders.
    pub file: String,
    /// The git repository it is in, or the scanned folder when there is none.
    pub project: String,
}

impl Place {
    /// The folder the file is in; empty for the top.
    pub fn folder(&self) -> &str {
        self.file.rsplit_once('/').map_or("", |(folder, _)| folder)
    }

    /// Whether a setting in `self` counts for `other`: it is in the same
    /// project, in the same folder or in one above it.
    pub fn covers(&self, other: &Self) -> bool {
        let folder = self.folder();
        self.project == other.project
            && (folder.is_empty() || other.folder() == folder || other.folder().strip_prefix(folder).is_some_and(|r| r.starts_with('/')))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dep {
    pub ecosystem: Ecosystem,
    pub name: String,
    pub place: Place,
    /// A package's own name, which it is published under.
    pub own: bool,
    pub source: Source,
}

/// A setting that takes matching names from one host only: an npm scope, or a
/// NuGet package source mapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub ecosystem: Ecosystem,
    /// A name, or its start followed by `*`.
    pub pattern: String,
    pub host: String,
    pub place: Place,
}

impl Rule {
    pub fn fits(&self, ecosystem: Ecosystem, name: &str) -> bool {
        ecosystem == self.ecosystem && matches(&self.pattern, name)
    }
}

/// `pattern` is a name, or its start followed by `*`.
pub fn matches(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(start) => name.get(..start.len()).is_some_and(|n| n.eq_ignore_ascii_case(start)),
        None => pattern.eq_ignore_ascii_case(name),
    }
}

#[derive(Debug, Default)]
pub struct Found {
    /// The file that is being read.
    pub place: Place,
    pub deps: Vec<Dep>,
    /// Settings that make confusion easier or harder, by file.
    pub notes: BTreeMap<String, Vec<String>>,
    pub rules: Vec<Rule>,
    /// Packages that live in the scanned folders, by project.
    pub local: BTreeSet<(String, Ecosystem, String)>,
    /// Names that a lock file takes from git or a folder, by the lock file's folder.
    pub elsewhere: BTreeSet<(String, Ecosystem, String)>,
    /// Files that the file being read asks to read too.
    pub includes: Vec<String>,
    pub errors: Vec<String>,
}

impl Found {
    fn add(&mut self, ecosystem: Ecosystem, name: &str, source: Source) {
        self.push(ecosystem, name, source, false);
    }

    /// From a lock file with the address it was downloaded from.
    fn add_from(&mut self, ecosystem: Ecosystem, name: &str, address: &str) {
        match source(address) {
            Some(source) => self.add(ecosystem, name, source),
            None => self.elsewhere(ecosystem, name),
        }
    }

    fn push(&mut self, ecosystem: Ecosystem, name: &str, source: Source, own: bool) {
        let name = name.trim();
        if ecosystem.accepts(name) {
            self.deps.push(Dep { ecosystem, name: name.to_string(), place: self.place.clone(), own, source });
        }
    }

    fn is_here(&mut self, ecosystem: Ecosystem, name: &str) {
        self.local.insert((self.place.project.clone(), ecosystem, ecosystem.key(name)));
    }

    fn elsewhere(&mut self, ecosystem: Ecosystem, name: &str) {
        self.elsewhere.insert((self.place.folder().to_string(), ecosystem, ecosystem.key(name)));
    }

    fn rule(&mut self, ecosystem: Ecosystem, pattern: String, host: String) {
        self.rules.push(Rule { ecosystem, pattern, host, place: self.place.clone() });
    }

    fn note(&mut self, text: impl Into<String>) {
        let notes = self.notes.entry(self.place.file.clone()).or_default();
        let text = text.into();
        if !notes.contains(&text) {
            notes.push(text);
        }
    }
}

/// The public registries, their download servers and their well-known full copies.
const PUBLIC_HOSTS: &[&str] = &[
    "registry.npmjs.org",
    "registry.yarnpkg.com",
    "registry.npmmirror.com",
    "registry.npm.taobao.org",
    "pypi.org",
    "pypi.python.org",
    "files.pythonhosted.org",
    "pypi.tuna.tsinghua.edu.cn",
    "rubygems.org",
    "index.rubygems.org",
    "gems.ruby-china.com",
    "packagist.org",
    "repo.packagist.org",
    "api.nuget.org",
    "www.nuget.org",
    "nuget.org",
];

/// Where an address leads. `None` when it is no web address: a folder, a file.
fn source(address: &str) -> Option<Source> {
    let (scheme, rest) = address.trim().split_once("://")?;
    // `sparse+https`, `registry+https`
    if !matches!(scheme.rsplit('+').next()?.to_ascii_lowercase().as_str(), "http" | "https") {
        return None;
    }
    let host = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let host = crate::report::clean(host.split(':').next()?).to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    Some(if PUBLIC_HOSTS.contains(&host.as_str()) { Source::Public } else { Source::Private(host) })
}

/// The host of an address, when it is not a public registry.
fn private_host(address: &str) -> Option<String> {
    match source(address)? {
        Source::Private(host) => Some(host),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    PackageJson,
    PackageLock,
    YarnLock,
    PnpmLock,
    BunLock,
    BunLockBinary,
    Npmrc,
    YarnRc,
    PnpmWorkspace,
    Bunfig,
    Requirements,
    Pyproject,
    SetupCfg,
    SetupPy,
    CondaEnvironment,
    PipConf,
    UvToml,
    Pipfile,
    PipfileLock,
    PoetryLock,
    UvLock,
    PdmLock,
    Pylock,
    Gemfile,
    GemfileLock,
    Gemspec,
    ComposerJson,
    ComposerLock,
    NuGetProject,
    NuGetPackages,
    NuGetLock,
    NuGetConfig,
}

/// Which reader a file needs, by its name and folder.
pub fn kind(path: &Path) -> Option<Kind> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let folder = path.parent().and_then(Path::file_name).map(|f| f.to_string_lossy().to_ascii_lowercase());
    let (stem, extension) = name.rsplit_once('.').unwrap_or((&name, ""));
    Some(match name.as_str() {
        "package.json" => Kind::PackageJson,
        "package-lock.json" | "npm-shrinkwrap.json" => Kind::PackageLock,
        "yarn.lock" => Kind::YarnLock,
        "pnpm-lock.yaml" => Kind::PnpmLock,
        "bun.lock" => Kind::BunLock,
        "bun.lockb" => Kind::BunLockBinary,
        ".npmrc" => Kind::Npmrc,
        ".yarnrc.yml" => Kind::YarnRc,
        "pnpm-workspace.yaml" => Kind::PnpmWorkspace,
        "bunfig.toml" => Kind::Bunfig,
        "pyproject.toml" => Kind::Pyproject,
        "setup.cfg" => Kind::SetupCfg,
        "setup.py" => Kind::SetupPy,
        "pip.conf" | "pip.ini" => Kind::PipConf,
        "uv.toml" => Kind::UvToml,
        "pipfile" => Kind::Pipfile,
        "pipfile.lock" => Kind::PipfileLock,
        "poetry.lock" => Kind::PoetryLock,
        "uv.lock" => Kind::UvLock,
        "pdm.lock" => Kind::PdmLock,
        "gemfile" | "gems.rb" => Kind::Gemfile,
        "gemfile.lock" | "gems.locked" => Kind::GemfileLock,
        "composer.json" => Kind::ComposerJson,
        "composer.lock" => Kind::ComposerLock,
        "packages.config" => Kind::NuGetPackages,
        "packages.lock.json" => Kind::NuGetLock,
        "nuget.config" => Kind::NuGetConfig,
        "directory.packages.props" | "directory.build.props" | "directory.build.targets" => Kind::NuGetProject,
        _ => match extension {
            "txt" | "in"
                if stem.contains("requirements")
                    || stem.contains("constraints")
                    || matches!(folder.as_deref(), Some("requirements" | "reqs")) =>
            {
                Kind::Requirements
            }
            "yml" | "yaml" if stem.starts_with("environment") => Kind::CondaEnvironment,
            "toml" if stem == "pylock" || stem.starts_with("pylock.") => Kind::Pylock,
            "gemspec" => Kind::Gemspec,
            "csproj" | "fsproj" | "vbproj" => Kind::NuGetProject,
            _ => return None,
        },
    })
}

/// Reads one file's text into `found`.
pub fn read(kind: Kind, text: &str, place: Place, found: &mut Found) {
    found.place = place;
    let result = match kind {
        Kind::PackageJson => npm::package_json(text, found),
        Kind::PackageLock => npm::package_lock(text, found),
        Kind::YarnLock => npm::yarn_lock(text, found),
        Kind::PnpmLock => npm::pnpm_lock(text, found),
        Kind::BunLock => npm::bun_lock(text, found),
        Kind::BunLockBinary => {
            found.note("a binary lock file, which depclaim cannot read; bun install --save-text-lockfile writes bun.lock");
            Ok(())
        }
        Kind::Npmrc => npm::npmrc(text, found),
        Kind::YarnRc => npm::yarnrc(text, found),
        Kind::PnpmWorkspace => npm::pnpm_workspace(text, found),
        Kind::Bunfig => npm::bunfig(text, found),
        Kind::Requirements => python::requirements(text, found),
        Kind::Pyproject => python::pyproject(text, found),
        Kind::SetupCfg => python::setup_cfg(text, found),
        Kind::SetupPy => python::setup_py(text, found),
        Kind::CondaEnvironment => python::conda_environment(text, found),
        Kind::PipConf => python::pip_conf(text, found),
        Kind::UvToml => python::uv_toml(text, found),
        Kind::Pipfile => python::pipfile(text, found),
        Kind::PipfileLock => python::pipfile_lock(text, found),
        Kind::PoetryLock => python::poetry_lock(text, found),
        Kind::UvLock => python::uv_lock(text, found),
        Kind::PdmLock => python::pdm_lock(text, found),
        Kind::Pylock => python::pylock(text, found),
        Kind::Gemfile => ruby::gemfile(text, found),
        Kind::GemfileLock => ruby::gemfile_lock(text, found),
        Kind::Gemspec => ruby::gemspec(text, found),
        Kind::ComposerJson => php::composer_json(text, found),
        Kind::ComposerLock => php::composer_lock(text, found),
        Kind::NuGetProject => nuget::project(text, found),
        Kind::NuGetPackages => nuget::packages_config(text, found),
        Kind::NuGetLock => nuget::lock(text, found),
        Kind::NuGetConfig => nuget::config(text, found),
    };
    if let Err(why) = result {
        found.errors.push(format!("{}: {why}", found.place.file));
    }
}

fn json(text: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))
}

fn toml(text: &str) -> Result<toml::Table, String> {
    text.parse::<toml::Table>().map_err(|e| format!("not valid TOML: {}", e.message()))
}

/// The `key: value` pairs of simple YAML, each with the keys above it. Lists
/// and anything fancier are left out; the settings read here need neither.
fn yaml_pairs(text: &str) -> Vec<(Vec<String>, String)> {
    let mut above: Vec<(usize, String)> = Vec::new();
    let mut pairs = Vec::new();
    for line in text.lines() {
        let line = line.split(" #").next().unwrap_or("").trim_end();
        let body = line.trim_start();
        if body.is_empty() || body.starts_with(['#', '-']) {
            continue;
        }
        let indent = line.len() - body.len();
        let quote = body.chars().next().filter(|c| matches!(c, '"' | '\''));
        let (key, rest) = match quote {
            Some(quote) => match body[1..].split_once(quote) {
                Some((key, rest)) => (key, rest.trim_start().strip_prefix(':')),
                None => continue,
            },
            None => match body.split_once(": ") {
                Some((key, rest)) => (key, Some(rest)),
                None => (body.trim_end_matches(':'), body.strip_suffix(':').map(|_| "")),
            },
        };
        let Some(value) = rest else { continue };
        while above.last().is_some_and(|(i, _)| *i >= indent) {
            above.pop();
        }
        let value = value.trim().trim_matches(['"', '\'']);
        if value.is_empty() {
            above.push((indent, key.to_string()));
        } else {
            let keys = above.iter().map(|(_, k)| k.clone()).chain([key.to_string()]).collect();
            pairs.push((keys, value.to_string()));
        }
    }
    pairs
}

#[cfg(test)]
mod testing {
    use super::*;

    /// Reads one file, which must be fine.
    pub fn one(kind: Kind, text: &str) -> Found {
        let mut found = Found::default();
        read(kind, text, Place { file: "f".into(), project: String::new() }, &mut found);
        assert!(found.errors.is_empty(), "{:?}", found.errors);
        found
    }

    /// `name`, `name (public)` or `name <host>`.
    pub fn names(found: &Found) -> Vec<String> {
        let mut all: Vec<String> = found
            .deps
            .iter()
            .map(|d| match &d.source {
                Source::Private(host) => format!("{} <{host}>", d.name),
                Source::Public => format!("{} (public)", d.name),
                Source::Unknown => d.name.clone(),
            })
            .collect();
        all.sort();
        all.dedup();
        all
    }

    pub fn notes(found: &Found) -> String {
        found.notes.values().flatten().cloned().collect::<Vec<_>>().join("\n")
    }

    pub fn elsewhere(found: &Found) -> Vec<&str> {
        found.elsewhere.iter().map(|(_, _, n)| n.as_str()).collect()
    }

    pub fn local(found: &Found) -> Vec<&str> {
        found.local.iter().map(|(_, _, n)| n.as_str()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_known_by_name_and_folder() {
        let kind = |p: &str| kind(Path::new(p));
        assert_eq!(kind("web/Package.json"), Some(Kind::PackageJson));
        assert_eq!(kind("requirements-dev.txt"), Some(Kind::Requirements));
        assert_eq!(kind("api/requirements/base.txt"), Some(Kind::Requirements));
        assert_eq!(kind("docs/base.txt"), None);
        assert_eq!(kind("Shop.Web/Shop.Web.csproj"), Some(Kind::NuGetProject));
        assert_eq!(kind("pylock.dev.toml"), Some(Kind::Pylock));
        assert_eq!(kind(".npmrc"), Some(Kind::Npmrc));
    }

    #[test]
    fn addresses_say_who_serves_a_package() {
        assert_eq!(source("https://user:secret@NPM.acme.internal:4873/x"), Some(Source::Private("npm.acme.internal".into())));
        assert_eq!(source("https://registry.npmjs.org/x"), Some(Source::Public));
        for no in ["../packages/x", "file:///srv/x", "https://", "git+ssh://git@github.com/a/b"] {
            assert_eq!(source(no), None, "{no}");
        }
    }

    #[test]
    fn only_real_names_go_into_an_address() {
        assert!(Ecosystem::Npm.accepts("@acme/ui") && Ecosystem::Npm.accepts("JSONStream"));
        assert!(Ecosystem::Packagist.accepts("acme/billing"));
        for bad in ["../x", "a b", "@acme/ui/x", "x?y", "", "@/x", "a%2fb", ".hidden"] {
            for ecosystem in [Ecosystem::Npm, Ecosystem::PyPI, Ecosystem::RubyGems, Ecosystem::Packagist, Ecosystem::NuGet] {
                assert!(!ecosystem.accepts(bad), "{ecosystem:?} {bad}");
            }
        }
    }

    #[test]
    fn a_setting_counts_for_its_folder_and_those_below_it() {
        let place = |file: &str, project: &str| Place { file: file.into(), project: project.into() };
        assert!(place(".npmrc", "").covers(&place("web/package.json", "")));
        assert!(place("web/.npmrc", "").covers(&place("web/ui/package.json", "")));
        assert!(!place("web/.npmrc", "").covers(&place("website/package.json", "")));
        assert!(!place(".npmrc", "").covers(&place("other/package.json", "other")));
    }

    #[test]
    fn simple_yaml() {
        let pairs =
            yaml_pairs("a: 1\nscopes:\n  # x\n  acme:\n    server: \"https://x/\" # y\n  '@b':\n    server: 'z'\nlist:\n  - q\nend: 2\n");
        let shown: Vec<_> = pairs.iter().map(|(k, v)| format!("{}={v}", k.join("/"))).collect();
        assert_eq!(shown, ["a=1", "scopes/acme/server=https://x/", "scopes/@b/server=z", "end=2"]);
    }
}
