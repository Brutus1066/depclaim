//! Python: requirements files, pyproject.toml, setup files, conda environments,
//! and the lock files of Pipenv, Poetry, uv, PDM and PEP 751.

use super::{Ecosystem, Found, Source, json, private_host, source, toml};
use regex::Regex;
use std::sync::LazyLock;
use toml::Value;

const PYPI: Ecosystem = Ecosystem::PyPI;
const EXTRA_INDEX: &str = "an extra index makes pip take the highest version from any index, PyPI included";

/// PyPI treats `Foo_Bar`, `foo-bar` and `foo.bar` as one name.
pub fn normalize(name: &str) -> String {
    let words = name.trim().split(['-', '_', '.']).filter(|w| !w.is_empty());
    words.collect::<Vec<_>>().join("-").to_ascii_lowercase()
}

const STDLIB: &str = include_str!("../stdlib.txt");

/// Standard library modules that people list by mistake. PyPI refuses to
/// register most of these names, so they are no risk.
pub fn is_stdlib(name: &str) -> bool {
    STDLIB.split_whitespace().any(|m| m.eq_ignore_ascii_case(name))
}

/// `requests[socks] >= 2 ; python_version < "3.8"` names `requests`. Direct
/// URL references (`name @ https://...`) come from elsewhere.
fn pep508(text: &str) -> Option<&str> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*([A-Za-z0-9][A-Za-z0-9._-]*)\s*(?:\[[^\]]*\])?\s*(@)?").unwrap());
    let captures = NAME.captures(text)?;
    captures.get(2).is_none().then(|| captures.get(1).map_or("", |m| m.as_str()))
}

fn add_all<'a>(lines: impl IntoIterator<Item = &'a str>, found: &mut Found) {
    for name in lines.into_iter().filter_map(pep508) {
        found.add(PYPI, name, Source::Unknown);
    }
}

/// What the indexes that pip looks in mean for the names here.
fn indexes(main: Option<&str>, extra: bool, found: &mut Found) {
    if extra {
        found.note(EXTRA_INDEX);
    } else if let Some(host) = main.and_then(private_host) {
        found.note(format!("sends pip to {host} alone, which protects these installs"));
    }
}

pub fn requirements(text: &str, found: &mut Found) -> Result<(), String> {
    let mut extra = false;
    let mut index = None;
    for line in text.lines() {
        let line = line.split(" #").next().unwrap_or("").trim();
        if line.starts_with('-') {
            let (option, value) = line.split_once([' ', '=', '\t']).unwrap_or((line, ""));
            let value = value.trim();
            match option {
                "--extra-index-url" => extra = true,
                "-i" | "--index-url" => index = Some(value),
                "-r" | "--requirement" | "-c" | "--constraint" => found.includes.push(value.to_string()),
                _ => {}
            }
        } else {
            // A line can go on after a backslash; a path has a slash before any marker.
            let spec = line.trim_end_matches('\\');
            if !spec.split(';').next().unwrap_or("").contains(['/', '\\']) {
                add_all([spec], found);
            }
        }
    }
    indexes(index, extra, found);
    Ok(())
}

pub fn pip_conf(text: &str, found: &mut Found) -> Result<(), String> {
    let values = ini(text);
    let get = |key: &str| values.iter().find(|(_, k, _)| k == key).map(|(_, _, v)| v.as_str());
    indexes(get("index-url"), get("extra-index-url").is_some(), found);
    Ok(())
}

/// `(section, key, value)`; a value can go on over indented lines.
fn ini(text: &str) -> Vec<(String, String, String)> {
    let mut section = String::new();
    let mut out: Vec<(String, String, String)> = Vec::new();
    for line in text.lines() {
        let body = line.trim();
        if body.is_empty() || body.starts_with(['#', ';']) {
        } else if let Some(name) = body.strip_prefix('[').and_then(|b| b.strip_suffix(']')) {
            section = name.trim().to_string();
        } else if line.starts_with([' ', '\t']) {
            if let Some((_, _, value)) = out.last_mut() {
                value.push('\n');
                value.push_str(body);
            }
        } else if let Some((key, value)) = body.split_once('=') {
            out.push((section.clone(), key.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    out
}

pub fn setup_cfg(text: &str, found: &mut Found) -> Result<(), String> {
    for (section, key, value) in ini(text) {
        match (section.as_str(), key.as_str()) {
            ("metadata", "name") => found.is_here(PYPI, &value),
            ("options", "install_requires" | "setup_requires" | "tests_require") | ("options.extras_require", _) => {
                add_all(value.lines(), found);
            }
            _ => {}
        }
    }
    Ok(())
}

/// Only lists written out in place; anything a program works out is not seen.
pub fn setup_py(text: &str, found: &mut Found) -> Result<(), String> {
    static LIST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:install_requires|setup_requires|tests_require)\s*=\s*\[((?:[^\]\[]|\[[^\]]*\])*)\]").unwrap());
    static STRING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""([^"\n]*)"|'([^'\n]*)'"#).unwrap());
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\bname\s*=\s*["']([^"'\n]+)["']"#).unwrap());
    // A `#` inside a string is rare here, and only shortens that line.
    let code: String = text.lines().map(|l| l.split('#').next().unwrap_or("").to_string() + "\n").collect();
    if let Some(name) = NAME.captures(&code) {
        found.is_here(PYPI, &name[1]);
    }
    for list in LIST.captures_iter(&code) {
        let strings = STRING.captures_iter(list.get(1).map_or("", |m| m.as_str()));
        add_all(strings.filter_map(|s| s.get(1).or(s.get(2))).map(|m| m.as_str()), found);
    }
    Ok(())
}

/// The packages under `- pip:`; the others come from conda's own channels.
pub fn conda_environment(text: &str, found: &mut Found) -> Result<(), String> {
    let mut pip = None;
    for line in text.lines() {
        let body = line.trim_start();
        let indent = line.len() - body.len();
        let Some(item) = body.strip_prefix("- ") else { continue };
        if item.trim_end() == "pip:" {
            pip = Some(indent);
        } else if pip.is_some_and(|at| indent > at) {
            let item = item.trim().trim_matches(['"', '\'']);
            if item.starts_with("--extra-index-url") {
                found.note(EXTRA_INDEX);
            } else if !item.starts_with('-') && !item.contains("://") {
                add_all([item], found);
            }
        } else {
            pip = None;
        }
    }
    Ok(())
}

fn strings(value: Option<&Value>) -> Vec<&str> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect()
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

/// `path = ["a", "b"]` follows the tables a and b.
fn at<'a>(value: &'a toml::Table, path: &[&str]) -> Option<&'a Value> {
    let (first, rest) = path.split_first()?;
    rest.iter().try_fold(value.get(*first)?, |v, key| v.get(key))
}

/// The address of the index called `name`, in a list of tables with a name and a url.
fn index_host(list: Option<&Value>, name: &str) -> Option<String> {
    let index = list?.as_array()?.iter().find(|s| text(s, "name") == Some(name))?;
    private_host(text(index, "url")?)
}

fn uv_settings(uv: &Value, found: &mut Found) {
    if text(uv, "index-strategy").is_some_and(|s| s.starts_with("unsafe")) {
        found.note("uv's unsafe index-strategy takes a name from any index, PyPI included");
    }
}

pub fn uv_toml(content: &str, found: &mut Found) -> Result<(), String> {
    uv_settings(&Value::Table(toml(content)?), found);
    Ok(())
}

pub fn pyproject(content: &str, found: &mut Found) -> Result<(), String> {
    let doc = toml(content)?;
    for path in [&["project", "name"][..], &["tool", "poetry", "name"]] {
        if let Some(name) = at(&doc, path).and_then(Value::as_str) {
            found.is_here(PYPI, name);
        }
    }

    // Where uv takes a package from, when that is not one of its indexes.
    let uv = at(&doc, &["tool", "uv"]);
    let mut pinned: Vec<(String, Source)> = Vec::new();
    for (name, value) in uv.and_then(|u| u.get("sources")).and_then(Value::as_table).into_iter().flatten() {
        let choices = value.as_array().map_or(std::slice::from_ref(value), Vec::as_slice);
        match choices.iter().find_map(|c| text(c, "index")) {
            Some(index) => {
                if let Some(host) = index_host(uv.and_then(|u| u.get("index")), index) {
                    pinned.push((normalize(name), Source::Private(host)));
                }
            }
            None => found.elsewhere(PYPI, name),
        }
    }
    if let Some(uv) = uv {
        uv_settings(uv, found);
    }

    let mut lists: Vec<&str> = Vec::new();
    for path in [
        &["project", "dependencies"][..],
        &["build-system", "requires"],
        &["tool", "uv", "dev-dependencies"],
        &["tool", "uv", "constraint-dependencies"],
        &["tool", "uv", "override-dependencies"],
    ] {
        lists.extend(strings(at(&doc, path)));
    }
    for path in [&["project", "optional-dependencies"][..], &["dependency-groups"], &["tool", "pdm", "dev-dependencies"]] {
        let groups = at(&doc, path).and_then(Value::as_table).into_iter().flat_map(|t| t.values());
        lists.extend(groups.flat_map(|v| strings(Some(v))));
    }
    for env in at(&doc, &["tool", "hatch", "envs"]).and_then(Value::as_table).into_iter().flat_map(|t| t.values()) {
        lists.extend(strings(env.get("dependencies")));
        lists.extend(strings(env.get("extra-dependencies")));
    }
    for name in lists.into_iter().filter_map(pep508) {
        let source = pinned.iter().find(|(n, _)| *n == normalize(name)).map_or(Source::Unknown, |(_, s)| s.clone());
        found.add(PYPI, name, source);
    }
    if let Some(poetry) = at(&doc, &["tool", "poetry"]) {
        poetry_tables(poetry, found);
    }
    Ok(())
}

fn poetry_tables(poetry: &Value, found: &mut Found) {
    let sources = poetry.get("source");
    let groups = poetry.get("group").and_then(Value::as_table).into_iter().flat_map(|g| g.values());
    let tables = [poetry.get("dependencies"), poetry.get("dev-dependencies")].into_iter().chain(groups.map(|g| g.get("dependencies")));
    for (name, spec) in tables.flatten().filter_map(Value::as_table).flatten().filter(|(n, _)| *n != "python") {
        if ["path", "git", "url", "file"].iter().any(|k| spec.get(k).is_some()) {
            found.elsewhere(PYPI, name);
            continue;
        }
        let host = text(spec, "source").and_then(|s| index_host(sources, s));
        found.add(PYPI, name, host.map_or(Source::Unknown, Source::Private));
    }
    let after = |s: &Value| matches!(text(s, "priority"), Some("supplemental" | "secondary"));
    if sources.and_then(Value::as_array).is_some_and(|l| l.iter().any(after)) {
        found.note("a supplemental Poetry source is searched after PyPI, so a name claimed on PyPI wins");
    }
}

pub fn pipfile(content: &str, found: &mut Found) -> Result<(), String> {
    let doc = toml(content)?;
    let sources = doc.get("source");
    let count = sources.and_then(Value::as_array).map_or(0, Vec::len);
    if count > 1 {
        found.note(format!("{count} package sources; a package without index = \"...\" can come from any of them"));
    }
    for (name, spec) in ["packages", "dev-packages"].iter().filter_map(|s| doc.get(*s)?.as_table()).flatten() {
        if ["path", "git", "file", "editable"].iter().any(|k| spec.get(k).is_some()) {
            found.elsewhere(PYPI, name);
            continue;
        }
        let host = text(spec, "index").and_then(|i| index_host(sources, i));
        found.add(PYPI, name, host.map_or(Source::Unknown, Source::Private));
    }
    Ok(())
}

pub fn pipfile_lock(content: &str, found: &mut Found) -> Result<(), String> {
    let json = json(content)?;
    let sources: Vec<(&str, &str)> =
        json["_meta"]["sources"].as_array().into_iter().flatten().filter_map(|s| Some((s["name"].as_str()?, s["url"].as_str()?))).collect();
    let all_public = !sources.is_empty() && sources.iter().all(|(_, url)| source(url) == Some(Source::Public));
    for (name, spec) in ["default", "develop"].iter().filter_map(|s| json[*s].as_object()).flatten() {
        if ["path", "git", "file"].iter().any(|k| spec.get(k).is_some()) {
            found.elsewhere(PYPI, name);
            continue;
        }
        let index = spec["index"].as_str().and_then(|i| sources.iter().find(|(n, _)| *n == i));
        let from = match index {
            Some((_, url)) => source(url),
            None => all_public.then_some(Source::Public),
        };
        found.add(PYPI, name, from.unwrap_or(Source::Unknown));
    }
    Ok(())
}

/// Every table of a list, with its name.
fn packages<'a>(doc: &'a toml::Table, key: &str) -> impl Iterator<Item = (&'a str, &'a Value)> {
    doc.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(|p| Some((text(p, "name")?, p)))
}

/// Poetry writes a source for everything that is not from PyPI.
pub fn poetry_lock(content: &str, found: &mut Found) -> Result<(), String> {
    for (name, package) in packages(&toml(content)?, "package") {
        match package.get("source").map(|s| (text(s, "type"), text(s, "url"))) {
            None => found.add(PYPI, name, Source::Public),
            Some((Some("legacy"), Some(url))) => found.add_from(PYPI, name, url),
            Some(_) => found.elsewhere(PYPI, name),
        }
    }
    Ok(())
}

pub fn uv_lock(content: &str, found: &mut Found) -> Result<(), String> {
    for (name, package) in packages(&toml(content)?, "package") {
        let Some(from) = package.get("source") else { continue };
        if let Some(registry) = text(from, "registry") {
            found.add_from(PYPI, name, registry);
        } else if from.get("editable").is_some() || from.get("virtual").is_some() {
            found.is_here(PYPI, name);
        } else {
            found.elsewhere(PYPI, name);
        }
    }
    Ok(())
}

/// PDM does not write down which index a package came from.
pub fn pdm_lock(content: &str, found: &mut Found) -> Result<(), String> {
    for (name, package) in packages(&toml(content)?, "package") {
        if ["path", "git", "url"].iter().any(|k| package.get(k).is_some()) {
            found.elsewhere(PYPI, name);
        } else {
            found.add(PYPI, name, Source::Unknown);
        }
    }
    Ok(())
}

/// pylock.toml, the common format of PEP 751.
pub fn pylock(content: &str, found: &mut Found) -> Result<(), String> {
    for (name, package) in packages(&toml(content)?, "packages") {
        if ["vcs", "directory", "archive"].iter().any(|k| package.get(k).is_some()) {
            found.elsewhere(PYPI, name);
            continue;
        }
        let wheel = package.get("wheels").and_then(Value::as_array).and_then(|w| w.first());
        let address = text(package, "index").or_else(|| text(wheel.or(package.get("sdist"))?, "url"));
        found.add(PYPI, name, address.and_then(source).unwrap_or(Source::Unknown));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::Kind;
    use super::super::testing::{elsewhere, local, names, notes, one};
    use super::*;

    #[test]
    fn requirements_skip_options_urls_and_paths() {
        let found = one(
            Kind::Requirements,
            "--extra-index-url https://pypi.acme.internal/simple\n-r base.txt\n-c ../constraints.txt\nrequests[socks]>=2 ; python_version>'3'\nAcme_Core==1.0 \\\n    --hash=sha256:aa\n-e ./local\ngit+https://x/y.git\nname @ https://x.example/n.whl\n./wheel.whl\nlocal/dir\n",
        );
        assert_eq!(names(&found), ["Acme_Core", "requests"]);
        assert_eq!(found.includes, ["base.txt", "../constraints.txt"]);
        assert!(notes(&found).contains("extra index"));
        assert!(notes(&one(Kind::Requirements, "--index-url=https://pypi.acme.internal/simple\nx\n")).contains("pypi.acme.internal alone"));
        assert_eq!(normalize("Acme_Core..x"), "acme-core-x");
        assert!(is_stdlib("asyncio") && !is_stdlib("requests"));
    }

    #[test]
    fn pyproject_reads_every_tool() {
        let found = one(
            Kind::Pyproject,
            r#"[build-system]
requires = ["acme-build"]
[project]
name = "Acme.App"
dependencies = ["httpx>=0.27", "acme-core", "acme_lib", "acme-git"]
[project.optional-dependencies]
dev = ["pytest"]
[dependency-groups]
lint = ["ruff", { include-group = "x" }]
[tool.uv]
index-strategy = "unsafe-best-match"
[tool.uv.sources]
acme-lib = { workspace = true }
acme-git = { git = "https://x/y" }
Acme_Core = { index = "acme" }
[[tool.uv.index]]
name = "acme"
url = "https://pypi.acme.internal/simple"
[tool.hatch.envs.test]
dependencies = ["coverage"]
[tool.poetry.dependencies]
python = "^3.12"
acme-ml = { version = "^1", source = "acme" }
local = { path = "../local" }
[[tool.poetry.source]]
name = "acme"
url = "https://poetry.acme.internal/simple"
priority = "supplemental"
"#,
        );
        assert_eq!(
            names(&found),
            [
                "acme-build",
                "acme-core <pypi.acme.internal>",
                "acme-git",
                "acme-ml <poetry.acme.internal>",
                "acme_lib",
                "coverage",
                "httpx",
                "pytest",
                "ruff"
            ]
        );
        // These two are left out when the names are joined.
        assert_eq!(elsewhere(&found), ["acme-git", "acme-lib", "local"]);
        assert_eq!(local(&found), ["acme-app"]);
        assert!(notes(&found).contains("supplemental") && notes(&found).contains("unsafe"));
    }

    #[test]
    fn older_setup_files_and_conda() {
        let cfg = one(
            Kind::SetupCfg,
            "[metadata]\nname = acme\n[options]\ninstall_requires =\n    requests>=2\n    # no\n    acme-core\n[options.extras_require]\ndev = pytest\n[flake8]\nignore = E1\n",
        );
        assert_eq!((names(&cfg), local(&cfg)), (vec!["acme-core".into(), "pytest".into(), "requests".into()], vec!["acme"]));
        let py = one(
            Kind::SetupPy,
            "setup(\n  name='acme',\n  install_requires=[\n    \"requests[socks]>=2\",  # 'not-this'\n    'acme-core',\n  ],\n  extras_require={'dev': ['x']},\n)\n",
        );
        assert_eq!(names(&py), ["acme-core", "requests"]);
        let conda =
            one(Kind::CondaEnvironment, "name: x\ndependencies:\n  - numpy\n  - pip:\n    - acme-ml==1\n    - -r more.txt\n  - scipy\n");
        assert_eq!(names(&conda), ["acme-ml"]);
        assert!(notes(&one(Kind::PipConf, "[global]\nextra-index-url = https://x/\n")).contains("extra index"));
    }

    #[test]
    fn python_lock_files() {
        let poetry = one(
            Kind::PoetryLock,
            "[[package]]\nname = \"httpx\"\n\n[[package]]\nname = \"acme-ml\"\n[package.source]\ntype = \"legacy\"\nurl = \"https://pypi.acme.internal/simple\"\nreference = \"acme\"\n\n[[package]]\nname = \"mine\"\n[package.source]\ntype = \"directory\"\nurl = \"../mine\"\n",
        );
        assert_eq!(names(&poetry), ["acme-ml <pypi.acme.internal>", "httpx (public)"]);
        let uv = one(
            Kind::UvLock,
            "[[package]]\nname = \"app\"\nsource = { editable = \".\" }\n\n[[package]]\nname = \"rich\"\nsource = { registry = \"https://pypi.org/simple\" }\n\n[[package]]\nname = \"acme-core\"\nsource = { registry = \"https://pypi.acme.internal/simple\" }\n\n[[package]]\nname = \"disk\"\nsource = { registry = \"../wheels\" }\n\n[[package]]\nname = \"tool\"\nsource = { git = \"https://x/y\" }\n",
        );
        assert_eq!(names(&uv), ["acme-core <pypi.acme.internal>", "rich (public)"]);
        assert_eq!((local(&uv), elsewhere(&uv)), (vec!["app"], vec!["disk", "tool"]));
        assert_eq!(names(&one(Kind::PdmLock, "[[package]]\nname = \"acme-core\"\nversion = \"1\"\n")), ["acme-core"]);
        let pylock = one(
            Kind::Pylock,
            "[[packages]]\nname = \"a\"\nindex = \"https://pypi.org/simple\"\n[[packages]]\nname = \"b\"\nwheels = [{ url = \"https://pypi.acme.internal/b.whl\" }]\n[[packages]]\nname = \"c\"\ndirectory = { path = \".\" }\n",
        );
        assert_eq!(names(&pylock), ["a (public)", "b <pypi.acme.internal>"]);
    }

    #[test]
    fn a_pipenv_lock_proves_public_only_with_public_sources() {
        let lock = |more: &str| {
            format!(
                r#"{{"_meta":{{"sources":[{{"name":"pypi","url":"https://pypi.org/simple"}}{more}]}},
                "default":{{"a":{{"index":"pypi"}},"b":{{"version":"==1"}},"c":{{"git":"https://x/y"}}}}}}"#
            )
        };
        assert_eq!(names(&one(Kind::PipfileLock, &lock(""))), ["a (public)", "b (public)"]);
        let two = lock(r#",{"name":"acme","url":"https://pypi.acme.internal/simple"}"#);
        assert_eq!(names(&one(Kind::PipfileLock, &two)), ["a (public)", "b"]);
        let pipfile = one(
            Kind::Pipfile,
            "[[source]]\nname = \"pypi\"\nurl = \"https://pypi.org/simple\"\n[[source]]\nname = \"acme\"\nurl = \"https://pypi.acme.internal/simple\"\n[packages]\nrequests = \"*\"\nacme = { version = \"*\", index = \"acme\" }\n",
        );
        assert_eq!(names(&pipfile), ["acme <pypi.acme.internal>", "requests"]);
        assert!(notes(&pipfile).contains("2 package sources"));
    }
}
