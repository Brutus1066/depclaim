//! Asking the public registries whether a name is taken.

use crate::http::{Web, get_patiently};
use crate::manifest::Ecosystem;
use regex::Regex;
use std::sync::LazyLock;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Nobody has it: anyone can publish under this name.
    Claimable,
    /// The name is free but its scope or vendor belongs to someone, and only
    /// they can publish into it.
    ScopeTaken(String),
    /// npm took the name after a report and holds it empty.
    Held,
    Taken,
    /// The registry would not refuse it, but it no longer accepts names like
    /// this from anyone.
    Refused(&'static str),
    Unknown(String),
}

#[cfg(test)]
const WAITS: [Duration; 0] = [];
#[cfg(not(test))]
const WAITS: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
];

/// `@scope/name` with the slash kept as the registry wants it.
fn npm_path(name: &str) -> String {
    name.replacen('/', "%2f", 1)
}

/// Enough of an answer to see whether the name exists; the start of npm's
/// document holds its dist-tags.
const ENOUGH: u64 = 4096;

fn ask(web: &dyn Web, url: &str, accept: &str) -> Result<(u16, Vec<u8>), String> {
    let reply = get_patiently(web, url, &[("Accept", accept)], ENOUGH, &WAITS)?;
    match reply.status {
        200 | 404 => Ok((reply.status, reply.body)),
        // npm answers 401 for a scoped name that does not exist.
        401 if url.contains("registry.npmjs.org") => Ok((404, Vec::new())),
        429 => Err(match reply.retry_after {
            Some(s) if s >= 60 => format!(
                "the registry asked to slow down for {} minutes",
                s.div_ceil(60)
            ),
            _ => "the registry asked to slow down; try again later".into(),
        }),
        status => Err(format!("the registry answered {status}")),
    }
}

pub fn check(web: &dyn Web, ecosystem: Ecosystem, name: &str) -> Status {
    let result = match ecosystem {
        Ecosystem::Npm => npm(web, name),
        Ecosystem::PyPI => {
            let url = format!("https://pypi.org/simple/{name}/");
            ask(web, &url, "application/vnd.pypi.simple.v1+json").map(|(status, _)| {
                if status == 200 {
                    Status::Taken
                } else {
                    Status::Claimable
                }
            })
        }
        Ecosystem::RubyGems => {
            let url = format!("https://rubygems.org/api/v1/gems/{name}.json");
            ask(web, &url, "application/json").map(|(status, _)| {
                if status == 200 {
                    Status::Taken
                } else {
                    Status::Claimable
                }
            })
        }
        Ecosystem::Packagist => packagist(web, name),
    };
    result.unwrap_or_else(Status::Unknown)
}

static LATEST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""dist-tags"\s*:\s*\{[^}]*"latest"\s*:\s*"([^"]+)""#).unwrap());

fn npm(web: &dyn Web, name: &str) -> Result<Status, String> {
    // The short document `npm install` reads, which npm's CDN keeps.
    let url = format!("https://registry.npmjs.org/{}", npm_path(name));
    let (status, body) = ask(web, &url, "application/vnd.npm.install-v1+json")?;
    if status == 200 {
        let start = String::from_utf8_lossy(&body);
        let held = LATEST
            .captures(&start)
            .is_some_and(|c| c[1].ends_with("-security"));
        return Ok(if held { Status::Held } else { Status::Taken });
    }
    let Some((scope, _)) = name.strip_prefix('@').and_then(|n| n.split_once('/')) else {
        if name.chars().any(|c| c.is_ascii_uppercase()) {
            return Ok(Status::Refused(
                "npm no longer accepts new names with capitals",
            ));
        }
        return Ok(Status::Claimable);
    };
    // A scope is a user or an organisation; only its members publish into it.
    let url = format!("https://registry.npmjs.org/-/org/{scope}/package");
    let (status, _) = ask(web, &url, "application/json")?;
    Ok(if status == 200 {
        Status::ScopeTaken(format!("@{scope}"))
    } else {
        Status::Claimable
    })
}

fn packagist(web: &dyn Web, name: &str) -> Result<Status, String> {
    let url = format!("https://repo.packagist.org/p2/{name}.json");
    let (status, _) = ask(web, &url, "application/json")?;
    if status == 200 {
        return Ok(Status::Taken);
    }
    // Once a vendor name is in use, only its maintainers add packages to it.
    let vendor = name.split('/').next().unwrap_or(name);
    let url = format!("https://packagist.org/packages/list.json?vendor={vendor}");
    let (_, body) = ask(web, &url, "application/json")?;
    // Only the start is read: a vendor in use lists at least one name.
    let start = String::from_utf8_lossy(&body).replace(char::is_whitespace, "");
    if !start.contains("\"packageNames\":[") {
        return Err("Packagist sent no list".into());
    }
    let used = !start.contains("\"packageNames\":[]");
    Ok(if used {
        Status::ScopeTaken(vendor.to_string())
    } else {
        Status::Claimable
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::Fake;

    #[test]
    fn npm_names_and_scopes() {
        let web = Fake::default();
        web.answer(
            "https://registry.npmjs.org/react",
            200,
            r#"{"name":"react","dist-tags":{"beta":"19.1.0-beta","latest":"19.0.0"},"versions":{"0.0.1":{"#,
        );
        web.answer("https://registry.npmjs.org/acme-core", 404, "");
        web.answer(
            "https://registry.npmjs.org/old-evil",
            200,
            r#"{"name":"old-evil","dist-tags":{"latest":"0.0.1-security"},"versions":{}}"#,
        );
        web.answer("https://registry.npmjs.org/MyLib", 404, "");
        web.answer("https://registry.npmjs.org/@acme%2fui", 404, "");
        web.answer("https://registry.npmjs.org/-/org/acme/", 404, "");
        web.answer("https://registry.npmjs.org/@babel%2fnope", 401, "");
        web.answer("https://registry.npmjs.org/-/org/babel/", 200, "{}");
        assert_eq!(check(&web, Ecosystem::Npm, "react"), Status::Taken);
        assert_eq!(check(&web, Ecosystem::Npm, "acme-core"), Status::Claimable);
        assert_eq!(check(&web, Ecosystem::Npm, "old-evil"), Status::Held);
        assert!(matches!(
            check(&web, Ecosystem::Npm, "MyLib"),
            Status::Refused(_)
        ));
        assert_eq!(check(&web, Ecosystem::Npm, "@acme/ui"), Status::Claimable);
        assert_eq!(
            check(&web, Ecosystem::Npm, "@babel/nope"),
            Status::ScopeTaken("@babel".into())
        );
    }

    #[test]
    fn other_registries() {
        let web = Fake::default();
        web.answer("https://pypi.org/simple/acme-ml/", 404, "");
        web.answer("https://rubygems.org/api/v1/gems/rails.json", 200, "{}");
        web.answer("https://repo.packagist.org/p2/acme/billing.json", 404, "");
        web.answer(
            "https://packagist.org/packages/list.json?vendor=acme",
            200,
            r#"{"packageNames":[]}"#,
        );
        web.answer("https://repo.packagist.org/p2/laravel/nope.json", 404, "");
        web.answer(
            "https://packagist.org/packages/list.json?vendor=laravel",
            200,
            r#"{"packageNames":["laravel/framework"]}"#,
        );
        web.answer("https://pypi.org/simple/broken/", 503, "");
        assert_eq!(check(&web, Ecosystem::PyPI, "acme-ml"), Status::Claimable);
        assert_eq!(check(&web, Ecosystem::RubyGems, "rails"), Status::Taken);
        assert_eq!(
            check(&web, Ecosystem::Packagist, "acme/billing"),
            Status::Claimable
        );
        assert_eq!(
            check(&web, Ecosystem::Packagist, "laravel/nope"),
            Status::ScopeTaken("laravel".into())
        );
        assert!(matches!(
            check(&web, Ecosystem::PyPI, "broken"),
            Status::Unknown(_)
        ));
    }
}
