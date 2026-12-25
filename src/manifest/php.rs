//! PHP: composer.json and composer.lock.

use super::{Ecosystem, Found, Source, json, private_host};
use serde_json::Value;

const PACKAGIST: Ecosystem = Ecosystem::Packagist;

pub fn composer_json(text: &str, found: &mut Found) -> Result<(), String> {
    let json = json(text)?;
    if let Some(name) = json["name"].as_str() {
        found.is_here(PACKAGIST, name);
    }
    // `php` and `ext-json` have no vendor, and are not packages.
    for name in ["require", "require-dev"].iter().filter_map(|f| json[*f].as_object()).flat_map(|m| m.keys()) {
        found.add(PACKAGIST, name, Source::Unknown);
    }
    let repositories = &json["repositories"];
    let list: Vec<&Value> = match repositories {
        Value::Array(list) => list.iter().collect(),
        Value::Object(map) => map.values().collect(),
        _ => Vec::new(),
    };
    let is_open = |r: &&Value| r["canonical"] == false && r["type"] == "composer" && r["url"].as_str().and_then(private_host).is_some();
    if list.iter().any(is_open) {
        found.note("a repository with \"canonical\": false lets Packagist offer the same names too");
    }
    if repositories["packagist.org"] == false || list.iter().any(|r| r["packagist.org"] == false) {
        found.note("turns Packagist off, which protects these installs");
    }
    Ok(())
}

pub fn composer_lock(text: &str, found: &mut Found) -> Result<(), String> {
    let json = json(text)?;
    for package in ["packages", "packages-dev"].iter().filter_map(|f| json[*f].as_array()).flatten() {
        let Some(name) = package["name"].as_str() else { continue };
        // Packages from Packagist report downloads back to it.
        if package["notification-url"].as_str().is_some_and(|u| u.contains("//packagist.org/")) {
            found.add(PACKAGIST, name, Source::Public);
            continue;
        }
        let address = package["dist"]["url"].as_str().or(package["source"]["url"].as_str()).unwrap_or("");
        let host = private_host(address).filter(|_| package["dist"]["type"] != "path");
        // Straight from a git host: a repository of its own, which Packagist cannot override.
        let is_git = |h: &String| {
            ["github.com", "gitlab.com", "bitbucket.org"]
                .iter()
                .any(|g| h.strip_suffix(g).is_some_and(|r| r.is_empty() || r.ends_with('.')))
        };
        match host {
            Some(host) if !is_git(&host) => found.add(PACKAGIST, name, Source::Private(host)),
            _ => found.elsewhere(PACKAGIST, name),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::Kind;
    use super::super::testing::{elsewhere, local, names, notes, one};

    #[test]
    fn composer_files() {
        let found = one(
            Kind::ComposerJson,
            r#"{"name":"Acme/App","require":{"php":">=8.2","ext-json":"*","laravel/framework":"^11","acme/billing":"^1"},
               "repositories":[{"type":"composer","url":"https://repo.acme.internal","canonical":false},{"packagist.org":false}]}"#,
        );
        assert_eq!((names(&found), local(&found)), (vec!["acme/billing".into(), "laravel/framework".into()], vec!["acme/app"]));
        assert!(notes(&found).contains("canonical") && notes(&found).contains("turns Packagist off"));
        let lock = one(
            Kind::ComposerLock,
            r#"{"packages":[{"name":"acme/billing","dist":{"url":"https://repo.acme.internal/dist/billing.zip"}},
              {"name":"acme/git","dist":{"url":"https://api.github.com/repos/acme/git/zipball/z"}},
              {"name":"acme/here","dist":{"type":"path","url":"../here"}},
              {"name":"monolog/monolog","notification-url":"https://packagist.org/downloads/","dist":{"url":"https://api.github.com/repos/x/y/zipball/z"}}]}"#,
        );
        assert_eq!(names(&lock), ["acme/billing <repo.acme.internal>", "monolog/monolog (public)"]);
        assert_eq!(elsewhere(&lock), ["acme/git", "acme/here"]);
    }
}
