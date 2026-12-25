//! Ruby: Gemfile, Gemfile.lock and gemspecs.

use super::{Ecosystem, Found, Source, private_host};
use regex::Regex;
use std::sync::LazyLock;

const GEMS: Ecosystem = Ecosystem::RubyGems;

/// One statement per item: a call can go on over lines that end in a comma.
fn statements(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut is_open = false;
    for line in text.lines() {
        let code = line.split(" #").next().unwrap_or("").trim();
        let code = if code.starts_with('#') { "" } else { code };
        match out.last_mut() {
            Some(last) if is_open => {
                last.push(' ');
                last.push_str(code);
            }
            _ => out.push(code.to_string()),
        }
        is_open = code.ends_with([',', '(']);
    }
    out
}

pub fn gemfile(text: &str, found: &mut Found) -> Result<(), String> {
    static GEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^gem[\s(]+['"]([^'"]+)['"]"#).unwrap());
    static SOURCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^source[\s(]+['"]([^'"]+)['"]"#).unwrap());
    static OWN_SOURCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?:\bsource:|:source\s*=>)\s*['"]([^'"]+)['"]"#).unwrap());
    static ELSEWHERE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:path|git|github|gist|bitbucket|gitlab):|:(?:path|git|github|gist)\s*=>").unwrap());
    static OPENS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bdo(?:\s*\|[^|]*\|)?$|^(?:if|unless|case|begin|def|while|until|for)\b").unwrap());
    // For each open block: the source its gems come from, and whether they come from git or a folder.
    let mut blocks: Vec<(Option<String>, bool)> = Vec::new();
    let mut global_sources = 0;
    for code in statements(text) {
        let (host, is_elsewhere) = blocks.last().cloned().unwrap_or_default();
        if code == "end" {
            blocks.pop();
        } else if OPENS.is_match(&code) {
            blocks.push(match SOURCE.captures(&code) {
                Some(address) => (private_host(&address[1]), false),
                None => (host, is_elsewhere || code.starts_with("path") || code.starts_with("git")),
            });
        } else if SOURCE.is_match(&code) {
            global_sources += 1;
        } else if let Some(gem) = GEM.captures(&code) {
            let own = OWN_SOURCE.captures(&code).map(|s| private_host(&s[1]));
            if is_elsewhere || ELSEWHERE.is_match(&code) {
                found.elsewhere(GEMS, &gem[1]);
            } else {
                found.add(GEMS, &gem[1], own.unwrap_or(host).map_or(Source::Unknown, Source::Private));
            }
        }
    }
    if global_sources > 1 {
        found.note(format!(
            "{global_sources} global sources; Bundler may take a gem from any of them (use a source block for private gems)"
        ));
    }
    Ok(())
}

pub fn gemfile_lock(text: &str, found: &mut Found) -> Result<(), String> {
    let mut section = "";
    let mut remotes: Vec<Option<String>> = Vec::new();
    for line in text.lines() {
        if !line.starts_with(' ') {
            section = line.trim();
            remotes.clear();
        } else if let Some(address) = line.trim().strip_prefix("remote:") {
            remotes.push(private_host(address));
        } else if line.starts_with("    ") && !line.starts_with("     ") {
            let name = line.trim().split(' ').next().unwrap_or("");
            let private = remotes.iter().flatten().next().cloned();
            match section {
                "GEM" if remotes.iter().all(Option::is_none) => found.add(GEMS, name, Source::Public),
                // Older versions of Bundler list several sources for all gems together.
                "GEM" if remotes.len() > 1 => found.add(GEMS, name, Source::Unknown),
                "GEM" => found.add(GEMS, name, private.map_or(Source::Unknown, Source::Private)),
                "GIT" | "PATH" => found.elsewhere(GEMS, name),
                _ => {}
            }
        }
    }
    Ok(())
}

pub fn gemspec(text: &str, found: &mut Found) -> Result<(), String> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\w\.name\s*=\s*['"]([^'"]+)['"]"#).unwrap());
    static NEEDS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\.add_(?:runtime_|development_)?dependency[\s(]+['"]([^'"]+)['"]"#).unwrap());
    for code in statements(text) {
        if let Some(name) = NAME.captures(&code) {
            found.is_here(GEMS, &name[1]);
        }
        if let Some(name) = NEEDS.captures(&code) {
            found.add(GEMS, &name[1], Source::Unknown);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::Kind;
    use super::super::testing::{elsewhere, local, names, notes, one};

    #[test]
    fn gemfiles_know_source_blocks() {
        let found = one(
            Kind::Gemfile,
            "source 'https://rubygems.org'\ngem 'rails', '~> 8' # web\nsource 'https://gems.acme.internal' do\n  if ENV['CI']\n    gem 'acme-ci'\n  end\n  gem 'acme-auth'\nend\ngroup :test do\n  gem 'rspec' if true\nend\ngem 'pinned', source: 'https://gems.acme.internal'\ngem 'local', path: '../local'\ngem 'vendored',\n  path: 'vendor/gems/vendored',\n  require: 'vendored'\npath 'engines' do\n  gem 'engine'\nend\ngem \"last\", :git => 'x'\n",
        );
        let host = "<gems.acme.internal>";
        assert_eq!(
            names(&found),
            [format!("acme-auth {host}"), format!("acme-ci {host}"), format!("pinned {host}"), "rails".into(), "rspec".into()]
        );
        assert_eq!(elsewhere(&found), ["engine", "last", "local", "vendored"]);
        assert!(notes(&one(Kind::Gemfile, "source 'https://rubygems.org'\nsource 'https://gems.acme.internal'\n")).contains("2 global"));
    }

    #[test]
    fn a_lock_with_two_sources_together_proves_nothing() {
        let lock = one(
            Kind::GemfileLock,
            "PATH\n  remote: .\n  specs:\n    mine (1.0)\n\nGEM\n  remote: https://gems.acme.internal/\n  specs:\n    acme-auth (1.0)\n      rails (>= 7)\n\nGEM\n  remote: https://rubygems.org/\n  specs:\n    rails (8.0.0)\n\nPLATFORMS\n  ruby\n",
        );
        assert_eq!(names(&lock), ["acme-auth <gems.acme.internal>", "rails (public)"]);
        assert_eq!(elsewhere(&lock), ["mine"]);
        let old = one(
            Kind::GemfileLock,
            "GEM\n  remote: https://gems.acme.internal/\n  remote: https://rubygems.org/\n  specs:\n    acme-auth (1.0)\n",
        );
        assert_eq!(names(&old), ["acme-auth"]);
    }

    #[test]
    fn gemspecs() {
        let spec = one(
            Kind::Gemspec,
            "Gem::Specification.new do |s|\n  s.name = \"acme-auth\"\n  s.add_dependency 'acme-core', '~> 1'\n  s.add_development_dependency(\"rspec\")\nend\n",
        );
        assert_eq!((names(&spec), local(&spec)), (vec!["acme-core".into(), "rspec".into()], vec!["acme-auth"]));
    }
}
