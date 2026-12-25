//! npm: package.json, the lock files of npm, Yarn, pnpm and Bun, and their settings.

use super::{Ecosystem, Found, Source, json, private_host, toml, yaml_pairs};
use serde_json::Value;

const NPM: Ecosystem = Ecosystem::Npm;

/// The registry name that a dependency installs, or `None` when it comes from
/// somewhere else: a path, git, a URL, the workspace.
fn target<'a>(name: &'a str, spec: &'a str) -> Option<&'a str> {
    let spec = spec.trim();
    if let Some(alias) = spec.strip_prefix("npm:") {
        // `npm:@scope/real@^1` installs `@scope/real`; Yarn also writes `npm:^1`.
        if let Some(at) = alias.get(1..).and_then(|a| a.find('@')) {
            return Some(&alias[..=at]);
        }
        let is_version = alias.starts_with(|c: char| !c.is_ascii_alphabetic() && c != '@') || matches!(alias, "" | "latest" | "next");
        return Some(if is_version { name } else { alias });
    }
    // Yarn patches a package from the registry; a catalog holds only its version.
    if spec.starts_with("patch:") || spec.starts_with("catalog:") {
        return Some(name);
    }
    let elsewhere = [
        "file:",
        "link:",
        "portal:",
        "workspace:",
        "exec:",
        "jsr:",
        "git",
        "bitbucket:",
        "gist:",
        "http:",
        "https:",
        "./",
        "../",
        "~/",
        "/",
    ];
    // `owner/repo` and `owner/repo#tag` mean a GitHub repository.
    (!elsewhere.iter().any(|p| spec.starts_with(p)) && !spec.contains('/')).then_some(name)
}

pub fn package_json(text: &str, found: &mut Found) -> Result<(), String> {
    let json = json(text)?;
    if let Some(name) = json["name"].as_str().filter(|n| NPM.accepts(n)) {
        found.is_here(NPM, name);
        // Published to a private registry: its own name is what an attacker
        // would publish on npm.
        if let Some(host) = json["publishConfig"]["registry"].as_str().and_then(private_host) {
            found.push(NPM, name, Source::Private(host), true);
        }
    }
    for field in ["dependencies", "devDependencies", "peerDependencies", "optionalDependencies"] {
        for (name, spec) in json[field].as_object().into_iter().flatten() {
            if let Some(name) = target(name, spec.as_str().unwrap_or("")) {
                found.add(NPM, name, Source::Unknown);
            }
        }
    }
    // These change what is installed for a package; only `npm:other` brings a new name.
    fn replaced(value: &Value, found: &mut Found) {
        match value {
            Value::String(spec) if spec.starts_with("npm:") => {
                if let Some(name) = target("", spec) {
                    found.add(NPM, name, Source::Unknown);
                }
            }
            Value::Object(map) => map.values().for_each(|v| replaced(v, found)),
            _ => {}
        }
    }
    for value in [&json["overrides"], &json["resolutions"], &json["pnpm"]["overrides"]] {
        replaced(value, found);
    }
    Ok(())
}

/// A package from a lock file, with the address it was downloaded from.
fn locked(name: &str, address: Option<&str>, found: &mut Found) {
    match address {
        None => found.add(NPM, name, Source::Unknown),
        // JSR is a registry of its own, and a git host serves no names.
        Some(a) if ["npm.jsr.io", "codeload.github.com", "github.com/"].iter().any(|h| a.contains(h)) => found.elsewhere(NPM, name),
        Some(a) => found.add_from(NPM, name, a),
    }
}

pub fn package_lock(text: &str, found: &mut Found) -> Result<(), String> {
    let json = json(text)?;
    if let Some(packages) = json["packages"].as_object() {
        for (key, entry) in packages {
            // A bundled package came inside another one, not from the registry.
            if key.is_empty() || entry["link"] == true || entry["inBundle"] == true {
                continue;
            }
            match key.rsplit_once("node_modules/") {
                Some((_, folder)) => locked(entry["name"].as_str().unwrap_or(folder), entry["resolved"].as_str(), found),
                // A workspace folder: its package lives here.
                None => {
                    if let Some(name) = entry["name"].as_str() {
                        found.is_here(NPM, name);
                    }
                }
            }
        }
        return Ok(());
    }
    // Lock files before npm 7.
    fn walk(deps: &Value, found: &mut Found) {
        for (name, entry) in deps.as_object().into_iter().flatten() {
            let version = entry["version"].as_str().unwrap_or("");
            // An alias has `npm:real@1.0.0` for a version.
            match target(name, version) {
                Some(real) if entry["bundled"] != true => locked(real, entry["resolved"].as_str(), found),
                _ => {}
            }
            walk(&entry["dependencies"], found);
        }
    }
    walk(&json["dependencies"], found);
    Ok(())
}

/// The name in `@scope/name@^1.0.0`, `name@npm:1.0.0` or `alias@npm:name@^1`.
fn spec_name(spec: &str) -> Option<&str> {
    let spec = spec.trim().trim_matches('"');
    let at = spec.get(1..)?.find('@')? + 1;
    target(&spec[..at], &spec[at + 1..])
}

pub fn yarn_lock(text: &str, found: &mut Found) -> Result<(), String> {
    let is_berry = text.lines().any(|l| l.starts_with("__metadata:"));
    if is_berry {
        // The address stands there only when the registry's own is not used, and
        // the file does not say which registry that is.
        for line in text.lines() {
            let Some(resolution) = line.strip_prefix("  resolution: ") else { continue };
            let resolution = resolution.trim().trim_matches('"');
            let (spec, settings) = resolution.split_once("::").unwrap_or((resolution, ""));
            let Some(at) = spec.get(1..).and_then(|s| s.find('@')) else { continue };
            if !spec[at + 2..].starts_with("npm:") {
                continue;
            }
            let archive = settings.split('&').find_map(|s| s.strip_prefix("__archiveUrl="));
            locked(&spec[..=at], archive.map(percent_decode).as_deref(), found);
        }
        return Ok(());
    }
    let mut names: Vec<&str> = Vec::new();
    for line in text.lines() {
        if let Some(header) = line.strip_suffix(':').filter(|l| !l.starts_with([' ', '#'])) {
            // Without a `resolved` line, nothing is known about the address.
            names.drain(..).for_each(|n| locked(n, None, found));
            for name in header.split(", ").filter_map(spec_name) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        } else if let Some(address) = line.trim().strip_prefix("resolved ") {
            names.drain(..).for_each(|n| locked(n, Some(address.trim_matches('"')), found));
        }
    }
    names.drain(..).for_each(|n| locked(n, None, found));
    Ok(())
}

fn percent_decode(text: &str) -> String {
    let mut out = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let code = after.get(..2).filter(|_| first == b'%').and_then(|h| std::str::from_utf8(h).ok());
        match code.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                rest = &after[2..];
            }
            None => {
                out.push(first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The name in the key of a pnpm package, and the host that older versions put
/// before it. `None` for packages from git, a folder or a URL.
fn pnpm_key(key: &str) -> Option<(String, Option<&str>)> {
    let key = key.split('(').next()?;
    let (host, key) = match key.split_once('/') {
        Some((first, rest)) if first.contains('.') && !first.contains('@') => (Some(first), rest),
        _ => (None, key.trim_start_matches('/')),
    };
    let starts_version = |v: &str| v.starts_with(|c: char| c.is_ascii_digit());
    // pnpm 7 and older: `/@scope/name/1.0.0_react@17.0.0`.
    let parts: Vec<&str> = key.split('/').collect();
    let words = if key.starts_with('@') { 2 } else { 1 };
    if parts.len() > words && starts_version(parts[words]) && !parts[words - 1].contains('@') {
        return Some((parts[..words].join("/"), host));
    }
    let at = key.get(1..)?.find('@')? + 1;
    starts_version(&key[at + 1..]).then(|| (key[..at].to_string(), host))
}

/// The file can hold several YAML documents; since format 13 (pnpm 13) they are
/// written as JSON with comments.
pub fn pnpm_lock(text: &str, found: &mut Found) -> Result<(), String> {
    let mut is_known = false;
    let lines: Vec<&str> = text.lines().collect();
    for document in lines.split(|l| l.trim_end() == "---") {
        if document.iter().find(|l| !l.trim().is_empty()).is_some_and(|l| l.starts_with('{')) {
            let json = json(&plain_json(&document.join("\n")))?;
            is_known |= !json["lockfileVersion"].is_null();
            for (key, entry) in json["packages"].as_object().into_iter().flatten() {
                if let Some((name, _)) = pnpm_key(key) {
                    let address = entry["tarball"].as_str().or(entry["resolution"]["tarball"].as_str());
                    locked(&name, address, found);
                }
            }
        } else {
            is_known |= document.iter().any(|l| l.starts_with("lockfileVersion:"));
            pnpm_yaml(document, found);
        }
    }
    if is_known { Ok(()) } else { Err("not a pnpm lock file that depclaim knows".into()) }
}

fn pnpm_yaml(lines: &[&str], found: &mut Found) {
    let mut in_packages = false;
    let mut current: Option<(String, Option<String>)> = None;
    let flush = |current: &mut Option<(String, Option<String>)>, found: &mut Found| {
        // pnpm leaves the address out for every registry it knows, also a private one.
        if let Some((name, address)) = current.take() {
            locked(&name, address.as_deref(), found);
        }
    };
    for line in lines.iter().filter(|l| !l.is_empty()) {
        if !line.starts_with(' ') {
            flush(&mut current, found);
            in_packages = line.trim_end() == "packages:";
        } else if !in_packages {
        } else if let Some(key) = line.strip_prefix("  ").filter(|l| !l.starts_with(' ')).and_then(|l| l.trim_end().strip_suffix(':')) {
            flush(&mut current, found);
            current = pnpm_key(key.trim_matches(['\'', '"'])).map(|(name, host)| (name, host.map(|h| format!("https://{h}/"))));
        } else if let (Some((_, at)), Some((_, address))) = (&mut current, line.split_once("tarball:")) {
            let address = address.split([',', '}']).next().unwrap_or("");
            *at = Some(address.trim().trim_matches(['"', '\'']).to_string());
        }
    }
    flush(&mut current, found);
}

/// JSON with comments and with commas before a closing bracket, made plain.
fn plain_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    // Where the last comma stands while only space followed it.
    let mut comma = None;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                comma = None;
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => while chars.next_if(|c| *c != '\n').is_some() {},
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            ',' => {
                comma = Some(out.len());
                out.push(c);
            }
            ']' | '}' => {
                if let Some(at) = comma.take() {
                    out.remove(at);
                }
                out.push(c);
            }
            c => {
                if !c.is_whitespace() {
                    comma = None;
                }
                out.push(c);
            }
        }
    }
    out
}

pub fn bun_lock(text: &str, found: &mut Found) -> Result<(), String> {
    let json = json(&plain_json(text))?;
    // "packages": { "react": ["react@19.0.0", "", { ... }, "sha512-..."] }
    for entry in json["packages"].as_object().into_iter().flat_map(|p| p.values()) {
        let Some((name, version)) = entry[0].as_str().and_then(|s| Some(s.split_at(s.get(1..)?.find('@')? + 1))) else { continue };
        if !version[1..].starts_with(|c: char| c.is_ascii_digit()) || entry[2]["bundled"] == true {
            continue;
        }
        locked(name, entry[1].as_str().filter(|a| !a.is_empty()), found);
    }
    Ok(())
}

/// `scope` is empty for the setting that counts for every package.
fn registry(scope: &str, address: &str, found: &mut Found) {
    let Some(host) = private_host(address) else { return };
    if scope.is_empty() {
        found.note(format!("every package comes from {host}; if it also serves npm's packages, a name claimed on npm can win"));
    } else {
        found.rule(NPM, format!("@{}/*", scope.trim_start_matches('@')), host);
    }
}

pub fn npmrc(text: &str, found: &mut Found) -> Result<(), String> {
    for line in text.lines().map(str::trim).filter(|l| !l.starts_with(['#', ';'])) {
        let Some((key, value)) = line.split_once('=') else { continue };
        let (key, value) = (key.trim(), value.trim().trim_matches(['"', '\'']));
        if key == "registry" {
            registry("", value, found);
        } else if let Some(scope) = key.strip_suffix(":registry").filter(|s| s.starts_with('@')) {
            registry(scope, value, found);
        }
    }
    Ok(())
}

pub fn yarnrc(text: &str, found: &mut Found) -> Result<(), String> {
    for (keys, value) in yaml_pairs(text) {
        match keys.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["npmRegistryServer"] => registry("", &value, found),
            ["npmScopes", scope, "npmRegistryServer"] => registry(scope, &value, found),
            _ => {}
        }
    }
    Ok(())
}

pub fn pnpm_workspace(text: &str, found: &mut Found) -> Result<(), String> {
    for (keys, value) in yaml_pairs(text) {
        match keys.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["registries", "default"] => registry("", &value, found),
            ["registries", scope] if scope.starts_with('@') => registry(scope, &value, found),
            // A catalog can give a package under another name.
            ["catalog", _] | ["catalogs", _, _] | ["overrides", _] if value.starts_with("npm:") => {
                if let Some(name) = target("", &value) {
                    found.add(NPM, name, Source::Unknown);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn bunfig(text: &str, found: &mut Found) -> Result<(), String> {
    let doc = toml(text)?;
    let address = |v: &toml::Value| v.as_str().or(v.get("url").and_then(|u| u.as_str())).map(str::to_string);
    let install = doc.get("install");
    if let Some(address) = install.and_then(|i| i.get("registry")).and_then(address) {
        registry("", &address, found);
    }
    for (scope, value) in install.and_then(|i| i.get("scopes")).and_then(|s| s.as_table()).into_iter().flatten() {
        if let Some(address) = address(value) {
            registry(scope, &address, found);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testing::{elsewhere, local, names, notes, one};
    use super::super::{Found, Kind, Place, read};
    use super::*;

    #[test]
    fn package_json_names_only_what_a_registry_serves() {
        let found = one(
            Kind::PackageJson,
            r#"{"name":"@acme/app","publishConfig":{"registry":"https://npm.acme.internal/"},
               "dependencies":{"react":"^19","@acme/ui":"1.2.0","local":"file:../local","ws":"workspace:*","gh":"acme/repo#main",
                 "alias":"npm:@acme/real@^2","tar":"https://x.example/t.tgz","from-jsr":"jsr:^1","cat":"catalog:","berry":"npm:^1.2",
                 "fixed":"patch:fixed@npm%3A1.0.0#x.patch"},
               "devDependencies":{"@types/node":"*"},"overrides":{"foo":{"bar":"npm:@acme/bar@1"},"baz":"2"}}"#,
        );
        assert_eq!(
            names(&found),
            ["@acme/app <npm.acme.internal>", "@acme/bar", "@acme/real", "@acme/ui", "@types/node", "berry", "cat", "fixed", "react"]
        );
        assert!(found.deps.iter().any(|d| d.own));
        assert_eq!(local(&found), ["@acme/app"]);
        assert_eq!(target("x", "npm:real"), Some("real"));
        assert_eq!(target("x", "npm:latest"), Some("x"));
    }

    #[test]
    fn npm_lock_files_say_where_each_package_came_from() {
        let lock = one(
            Kind::PackageLock,
            r#"{"lockfileVersion":3,"packages":{"":{},
              "packages/ui":{"name":"@acme/ui"},
              "node_modules/@acme/ui":{"link":true},
              "node_modules/@acme/core":{"resolved":"https://npm.acme.internal/@acme/core/-/core-1.0.0.tgz"},
              "node_modules/a/node_modules/left-pad":{"resolved":"https://registry.npmjs.org/left-pad/-/left-pad-1.0.0.tgz"},
              "node_modules/other":{"name":"real","version":"1.0.0"},
              "node_modules/a/node_modules/inside":{"inBundle":true},
              "node_modules/mine":{"resolved":"file:../mine"}}}"#,
        );
        assert_eq!(names(&lock), ["@acme/core <npm.acme.internal>", "left-pad (public)", "real"]);
        assert_eq!((local(&lock), elsewhere(&lock)), (vec!["@acme/ui"], vec!["mine"]));
        let old = one(
            Kind::PackageLock,
            r#"{"lockfileVersion":1,"dependencies":{"a":{"version":"1.0.0","resolved":"https://registry.npmjs.org/a.tgz",
              "dependencies":{"b":{"version":"1.0.0","bundled":true},"c":{"version":"file:../c"},"d":{"version":"npm:real@1.0.0"}}}}}"#,
        );
        assert_eq!(names(&old), ["a (public)", "real"]);
    }

    #[test]
    fn yarn_lock_files() {
        let classic = one(
            Kind::YarnLock,
            "# yarn lockfile v1\n\n\"@acme/core@^1.0.0\", \"@acme/core@^1.1.0\":\n  version \"1.1.0\"\n  resolved \"https://npm.acme.internal/core.tgz\"\n\nlodash@^4:\n  version \"4.17.21\"\n  resolved \"https://registry.yarnpkg.com/lodash/-/lodash-4.17.21.tgz\"\n\n\"mermaid-v11@npm:mermaid@11.16.1\":\n  version \"11.16.1\"\n",
        );
        assert_eq!(names(&classic), ["@acme/core <npm.acme.internal>", "lodash (public)", "mermaid"]);
        let berry = one(
            Kind::YarnLock,
            "__metadata:\n  version: 8\n\n\"@acme/core@npm:^1.0.0\":\n  version: 1.0.0\n  resolution: \"@acme/core@npm:1.0.0::__archiveUrl=https%3A%2F%2Fnpm.acme.internal%2Fcore.tgz\"\n\n\"alias@npm:real@^1, real@npm:^1\":\n  resolution: \"real@npm:1.0.0\"\n\n\"app@workspace:.\":\n  resolution: \"app@workspace:.\"\n\n\"fixed@patch:fixed@npm%3A1.0.0#x\":\n  resolution: \"fixed@patch:fixed@npm%3A1.0.0#x\"\n",
        );
        assert_eq!(names(&berry), ["@acme/core <npm.acme.internal>", "real"]);
    }

    #[test]
    fn pnpm_lock_files_do_not_prove_a_name_is_public() {
        let pnpm = one(
            Kind::PnpmLock,
            "lockfileVersion: '9.0'\n\nimporters:\n  .:\n    dependencies: {}\n\npackages:\n\n  '@acme/core@1.0.0':\n    resolution: {integrity: sha512-x, tarball: https://npm.acme.internal/core.tgz}\n\n  lodash@4.17.21:\n    resolution: {integrity: sha512-y}\n\n  thing@https://codeload.github.com/a/b/tar.gz/1:\n    resolution: {tarball: https://codeload.github.com/a/b/tar.gz/1}\n\n  mine@file:../mine:\n    resolution: {directory: ../mine}\n\nsnapshots:\n\n  zzz@4.17.21: {}\n",
        );
        assert_eq!(names(&pnpm), ["@acme/core <npm.acme.internal>", "lodash"]);
        for (key, name) in [
            ("/@old/pkg/2.0.0", "@old/pkg"),
            ("/foo/1.0.0_react@17.0.0", "foo"),
            ("/foo@1.0.0(react@18.0.0)", "foo"),
            ("@s/n@1.0.0(@s/m@2.0.0)", "@s/n"),
        ] {
            assert_eq!(pnpm_key(key), Some((name.into(), None)), "{key}");
        }
        assert_eq!(pnpm_key("npm.acme.internal/@acme/x/1.0.0"), Some(("@acme/x".into(), Some("npm.acme.internal"))));
    }

    #[test]
    fn pnpm_13_writes_json_after_its_own_document() {
        let both = one(
            Kind::PnpmLock,
            "---\nlockfileVersion: '9.0'\n\npackages:\n\n  pnpm@12.0.0:\n    resolution: {integrity: x}\n\n---\n{\n\t\"lockfileVersion\": \"13.0\",\n\t\"packages\": {\n\t\t\"@acme/ui@1.0.0\": {\n\t\t\t\"integrity\": \"x\",\n\t\t},\n\t\t\"node@runtime:26.0.0\": {},\n\t},\n}\n",
        );
        assert_eq!(names(&both), ["@acme/ui", "pnpm"]);
        let mut found = Found::default();
        read(Kind::PnpmLock, "something: else\n", Place::default(), &mut found);
        assert_eq!(found.errors.len(), 1);
    }

    #[test]
    fn bun_lock_files_with_their_loose_json() {
        let bun = one(
            Kind::BunLock,
            r#"{ // bun
              "lockfileVersion": 1,
              "packages": {
                "react": ["react@19.0.0", "", {}, "sha512-a,]"],
                "@acme/core": ["@acme/core@1.0.0", "https://npm.acme.internal/core.tgz", { "dependencies": { "a": "1", } }, "sha512-b"],
                "ui": ["ui@workspace:packages/ui"], /* here */
                "gh": ["gh@github:a/b#1", {}, "x"],
                "alias": ["real@1.0.0", "", {}, "sha512-c"],
              },
            }"#,
        );
        assert_eq!(names(&bun), ["@acme/core <npm.acme.internal>", "react", "real"]);
        assert_eq!(plain_json(r#"{"a":"\\",/*,]*/"b":[1,2 , ],}"#), r#"{"a":"\\","b":[1,2  ]}"#);
    }

    #[test]
    fn settings_send_scopes_to_a_registry() {
        let place = Place { file: "web/x".into(), project: String::new() };
        for (kind, text) in [
            (Kind::Npmrc, "@acme:registry=https://npm.acme.internal/\n//npm.acme.internal/:_authToken=${TOKEN}\n"),
            (Kind::YarnRc, "nodeLinker: node-modules\nnpmScopes:\n  acme:\n    npmRegistryServer: \"https://npm.acme.internal\"\n"),
            (Kind::Bunfig, "[install.scopes]\nacme = { url = \"https://npm.acme.internal/\", token = \"$T\" }\n"),
            (Kind::PnpmWorkspace, "packages:\n  - 'x/*'\nregistries:\n  '@acme': https://npm.acme.internal/\n"),
        ] {
            let mut found = Found::default();
            read(kind, text, place.clone(), &mut found);
            assert_eq!(found.rules.len(), 1, "{kind:?}");
            assert!(found.rules[0].fits(NPM, "@acme/ui") && !found.rules[0].fits(NPM, "@acmeco/ui"));
            assert_eq!(found.rules[0].host, "npm.acme.internal");
        }
        assert!(notes(&one(Kind::Npmrc, "registry = https://npm.acme.internal/")).contains("npm.acme.internal"));
        assert!(notes(&one(Kind::Npmrc, "registry = https://registry.npmjs.org/")).is_empty());
    }
}
