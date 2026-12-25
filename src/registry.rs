//! Asking the public registries whether a name is taken.

use crate::http::{Web, get_patiently};
use crate::manifest::Ecosystem;
use regex::Regex;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Anyone can publish under this name, with what else is good to know.
    Claimable(Option<String>),
    /// The name is free but its scope or vendor belongs to someone, and only
    /// they can publish into it.
    ScopeTaken(String),
    /// npm took the name after a report and holds it empty.
    Held,
    Taken,
    /// Free, but the registry no longer accepts names like this from anyone.
    Refused(&'static str),
    /// Lives in the scanned project itself.
    Here,
    Unknown(String),
}

#[cfg(test)]
const WAITS: [Duration; 0] = [];
#[cfg(not(test))]
const WAITS: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(15)];

/// Enough of an answer to see whether the name exists; the start of npm's
/// document holds its dist-tags.
const ENOUGH: u64 = 4096;

type Answer = Result<bool, String>;

pub struct Registries<'a> {
    web: &'a dyn Web,
    /// Whether a scope or vendor is in use, asked once for all its names.
    scopes: Mutex<HashMap<String, Arc<OnceLock<Answer>>>>,
    /// Registries that asked for a pause, with what they said.
    paused: Mutex<HashMap<Ecosystem, String>>,
}

impl<'a> Registries<'a> {
    pub fn new(web: &'a dyn Web) -> Self {
        Self { web, scopes: Mutex::default(), paused: Mutex::default() }
    }

    pub fn check(&self, ecosystem: Ecosystem, name: &str) -> Status {
        if let Some(why) = self.paused.lock().unwrap().get(&ecosystem) {
            return Status::Unknown(why.clone());
        }
        let result = match ecosystem {
            Ecosystem::Npm => self.npm(name),
            Ecosystem::PyPI => self.plain(ecosystem, format!("https://pypi.org/simple/{name}/"), "application/vnd.pypi.simple.v1+json"),
            Ecosystem::RubyGems => self.plain(ecosystem, format!("https://rubygems.org/api/v1/gems/{name}.json"), "application/json"),
            Ecosystem::NuGet => {
                let url = format!("https://api.nuget.org/v3-flatcontainer/{}/index.json", name.to_ascii_lowercase());
                self.plain(ecosystem, url, "application/json")
            }
            Ecosystem::Packagist => self.packagist(name),
        };
        result.unwrap_or_else(Status::Unknown)
    }

    /// The start of the answer, or `None` when there is nothing.
    fn ask(&self, ecosystem: Ecosystem, url: &str, accept: &str) -> Result<Option<String>, String> {
        let reply = get_patiently(self.web, url, &[("Accept", accept)], ENOUGH, &WAITS)?;
        match reply.status {
            200 => Ok(Some(String::from_utf8_lossy(&reply.body).into_owned())),
            404 => Ok(None),
            // npm answers 401 for some scoped names that do not exist.
            401 if ecosystem == Ecosystem::Npm => Ok(None),
            429 => {
                let why = match reply.retry_after {
                    Some(s) if s >= 60 => format!("the registry asked to slow down for {} minutes", s.div_ceil(60)),
                    _ => "the registry asked to slow down; try again later".to_string(),
                };
                self.paused.lock().unwrap().insert(ecosystem, why.clone());
                Err(why)
            }
            status => Err(format!("the registry answered {status}")),
        }
    }

    fn plain(&self, ecosystem: Ecosystem, url: String, accept: &str) -> Result<Status, String> {
        Ok(if self.ask(ecosystem, &url, accept)?.is_some() { Status::Taken } else { Status::Claimable(None) })
    }

    fn once(&self, key: String, ask: impl FnOnce() -> Answer) -> Answer {
        let cell = self.scopes.lock().unwrap().entry(key).or_default().clone();
        cell.get_or_init(ask).clone()
    }

    /// The short document that `npm install` reads, which npm's CDN keeps.
    fn npm_document(&self, name: &str) -> Result<Option<String>, String> {
        let url = format!("https://registry.npmjs.org/{}", name.replacen('/', "%2f", 1));
        self.ask(Ecosystem::Npm, &url, "application/vnd.npm.install-v1+json")
    }

    fn npm(&self, name: &str) -> Result<Status, String> {
        static LATEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""dist-tags"\s*:\s*\{[^}]*"latest"\s*:\s*"([^"]+)""#).unwrap());
        static REMOVED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"^\s*\{\s*"name"\s*:\s*"[^"]*"\s*,\s*"modified"\s*:\s*"(\d{4}-\d\d-\d\d)[^"]*"\s*\}\s*$"#).unwrap()
        });
        let mut note = None;
        if let Some(start) = self.npm_document(name)? {
            // Of a package that was unpublished, only the name and the day are left.
            let Some(removed) = REMOVED.captures(&start) else {
                let is_held = LATEST.captures(&start).is_some_and(|c| c[1].ends_with("-security"));
                return Ok(if is_held { Status::Held } else { Status::Taken });
            };
            note = Some(format!("it was on npm until it was unpublished on {}", &removed[1]));
        }
        if let Some((scope, _)) = name.strip_prefix('@').and_then(|n| n.split_once('/')) {
            // A scope is a user or an organisation; only its members publish into it.
            let is_used = self.once(format!("@{scope}"), || {
                let url = format!("https://registry.npmjs.org/-/org/{scope}/package");
                Ok(self.ask(Ecosystem::Npm, &url, "application/json")?.is_some())
            })?;
            return Ok(if is_used { Status::ScopeTaken(format!("@{scope}")) } else { Status::Claimable(note) });
        }
        if name.chars().any(|c| c.is_ascii_uppercase()) {
            return Ok(Status::Refused("npm no longer accepts new names with capitals"));
        }
        // npm refuses a new name that differs only in punctuation. Only one of
        // the possible others is looked at, so this is a hint and no more.
        let plain = name.replace(['-', '_', '.'], "");
        if note.is_none() && plain != name && self.npm_document(&plain)?.is_some() {
            note = Some(format!("npm may refuse it as too close to {plain}, which exists"));
        }
        Ok(Status::Claimable(note))
    }

    fn packagist(&self, name: &str) -> Result<Status, String> {
        let ask = |url: String| self.ask(Ecosystem::Packagist, &url, "application/json");
        if ask(format!("https://repo.packagist.org/p2/{name}.json"))?.is_some() {
            return Ok(Status::Taken);
        }
        // Once a vendor name is in use, only its maintainers add packages to it.
        let vendor = name.split('/').next().unwrap_or(name);
        let is_used = self.once(vendor.to_string(), || {
            // Only the start is read: a vendor in use lists at least one name.
            let start = ask(format!("https://packagist.org/packages/list.json?vendor={vendor}"))?.unwrap_or_default();
            let start = start.replace(char::is_whitespace, "");
            if !start.contains("\"packageNames\":[") {
                return Err("Packagist sent no list".into());
            }
            Ok(!start.contains("\"packageNames\":[]"))
        })?;
        Ok(if is_used { Status::ScopeTaken(vendor.to_string()) } else { Status::Claimable(None) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::Fake;

    const NPM: &str = "https://registry.npmjs.org/";

    #[test]
    fn npm_names_and_scopes() {
        let web = Fake::default();
        let answer = |path: &str, status, body| web.answer(&format!("{NPM}{path}"), status, body);
        answer("react", 200, r#"{"name":"react","dist-tags":{"beta":"19.1.0-beta","latest":"19.0.0"},"versions":{"0.0.1":{"#);
        answer("acme-core", 404, "");
        answer("acmecore", 200, r#"{"dist-tags":{"latest":"1.0.0"}}"#);
        answer("old-evil", 200, r#"{"name":"old-evil","dist-tags":{"latest":"0.0.1-security"},"versions":{}}"#);
        answer("gone", 200, r#"{"name":"gone","modified":"2026-12-25T00:40:14.670Z"}"#);
        answer("MyLib", 404, "");
        answer("@acme%2fui", 404, "");
        answer("@acme%2fcore", 404, "");
        // Asked once for both names.
        answer("-/org/acme/", 404, "");
        answer("@babel%2fnope", 401, "");
        answer("-/org/babel/", 200, "{}");
        let registries = Registries::new(&web);
        let check = |name| registries.check(Ecosystem::Npm, name);
        assert_eq!(check("react"), Status::Taken);
        assert!(matches!(check("acme-core"), Status::Claimable(Some(why)) if why.contains("too close to acmecore")));
        assert_eq!(check("old-evil"), Status::Held);
        assert!(matches!(check("gone"), Status::Claimable(Some(why)) if why.ends_with("unpublished on 2026-12-25")));
        assert!(matches!(check("MyLib"), Status::Refused(_)));
        assert_eq!(check("@acme/ui"), Status::Claimable(None));
        assert_eq!(check("@acme/core"), Status::Claimable(None));
        assert_eq!(check("@babel/nope"), Status::ScopeTaken("@babel".into()));
    }

    #[test]
    fn other_registries() {
        let web = Fake::default();
        web.answer("https://pypi.org/simple/acme-ml/", 404, "");
        web.answer("https://pypi.org/simple/broken/", 503, "");
        web.answer("https://rubygems.org/api/v1/gems/rails.json", 200, "{}");
        web.answer("https://api.nuget.org/v3-flatcontainer/acme.core/index.json", 404, "");
        web.answer("https://repo.packagist.org/p2/acme/billing.json", 404, "");
        web.answer("https://packagist.org/packages/list.json?vendor=acme", 200, r#"{"packageNames":[]}"#);
        web.answer("https://repo.packagist.org/p2/laravel/nope.json", 404, "");
        web.answer("https://packagist.org/packages/list.json?vendor=laravel", 200, r#"{"packageNames":["laravel/framework"]}"#);
        let registries = Registries::new(&web);
        assert_eq!(registries.check(Ecosystem::PyPI, "acme-ml"), Status::Claimable(None));
        assert!(matches!(registries.check(Ecosystem::PyPI, "broken"), Status::Unknown(_)));
        assert_eq!(registries.check(Ecosystem::RubyGems, "rails"), Status::Taken);
        assert_eq!(registries.check(Ecosystem::NuGet, "Acme.Core"), Status::Claimable(None));
        assert_eq!(registries.check(Ecosystem::Packagist, "acme/billing"), Status::Claimable(None));
        assert_eq!(registries.check(Ecosystem::Packagist, "laravel/nope"), Status::ScopeTaken("laravel".into()));
    }
}
