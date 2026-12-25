//! What the user sees.

use crate::manifest::{Ecosystem, Found};
use crate::registry::Status;
use crate::scan::{Mirror, Name};
use anstyle::{AnsiColor, Style};
use serde_json::{Value, json};
use std::fmt::Write;

const RED: Style = AnsiColor::Red.on_default().bold();
const YELLOW: Style = AnsiColor::Yellow.on_default().bold();
const MAGENTA: Style = AnsiColor::Magenta.on_default().bold();
const GREEN: Style = AnsiColor::Green.on_default();
const DIM: Style = Style::new().dimmed();
const BOLD: Style = Style::new().bold();

/// Text from a file or the network cannot move the cursor, hide something or
/// turn the reading direction around.
pub fn clean(text: &str) -> String {
    let is_hidden =
        |c: char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    text.chars().filter(|c| !is_hidden(*c)).collect()
}

fn why(name: &Name) -> Vec<String> {
    let registry = name.ecosystem.label();
    let mut lines = Vec::new();
    match &name.status {
        Status::Claimable(note) => {
            let scope = name.name.split_once('/').map(|(s, _)| s);
            lines.push(match (name.ecosystem, scope) {
                (Ecosystem::Npm, Some(scope)) => format!("anyone can create the {scope} scope on npm and publish this"),
                (Ecosystem::Packagist, Some(vendor)) => format!("anyone can take the {vendor} vendor on Packagist and publish this"),
                _ => format!("anyone can publish this name on {registry}"),
            });
            lines.extend(note.clone());
        }
        Status::ScopeTaken(scope) => {
            lines.push(format!("free, but only the owners of {scope} can publish it"));
        }
        Status::Held => lines.push(format!("{registry} holds this name empty after a report: what was there was malicious")),
        Status::Refused(why) => lines.push(format!("free, but {why}")),
        Status::Unknown(why) => lines.push(format!("could not check: {why}")),
        Status::Taken if name.on_both() => lines.push(format!("{registry} has a public package with this name: make sure it is yours")),
        Status::Here => lines.push("lives in this project".into()),
        Status::Taken => {}
    }
    if name.own {
        lines.push(format!("a package here is published under this name to {}", name.private.as_deref().unwrap_or("a private registry")));
    } else if let Some(host) = name.private.as_ref().filter(|h| name.protected.as_ref() != Some(*h)) {
        if name.mirror && name.claimable() {
            lines.push(format!(
                "comes from {host}, which also serves public packages: if it asks {} for names it lacks, a copy published there can win",
                name.ecosystem.label()
            ));
        } else {
            lines.push(format!("comes from {host}"));
        }
    }
    if let Some(host) = &name.protected
        && (name.claimable() || name.on_both())
    {
        lines.push(format!("a setting here takes it only from {host}, which protects installs that use it"));
    }
    lines
}

fn label(name: &Name) -> (&'static str, Style) {
    match &name.status {
        Status::Claimable(_) => ("CLAIMABLE", RED),
        Status::Held => ("HELD", MAGENTA),
        Status::Taken if name.on_both() => ("ON BOTH", YELLOW),
        Status::Unknown(_) => ("UNCHECKED", DIM),
        Status::ScopeTaken(_) => ("SCOPED", GREEN),
        Status::Refused(_) => ("REFUSED", GREEN),
        Status::Here => ("LOCAL", GREEN),
        Status::Taken => ("PUBLIC", GREEN),
    }
}

/// The first few files, and how many more there are.
fn files_of(name: &Name) -> String {
    let shown = name.files.iter().take(3).map(|f| clean(f)).collect::<Vec<_>>().join(", ");
    match name.files.len() {
        0..=3 => shown,
        more => format!("{shown} and {} more", more - 3),
    }
}

pub fn text(names: &[Name], mirrors: &[Mirror], found: &Found, files: usize, all: bool) -> String {
    let mut out = String::new();
    let rank = |n: &Name| match &n.status {
        Status::Claimable(_) => 0,
        Status::Taken if n.on_both() => 1,
        Status::Held => 2,
        Status::Unknown(_) => 3,
        _ => 4,
    };
    // The names that are fine only with --all.
    let mut list: Vec<&Name> = names.iter().filter(|n| all || rank(n) < 4).collect();
    list.sort_by_key(|n| rank(n));
    let width = list.iter().map(|n| n.name.chars().count()).max().unwrap_or(0).min(48);
    for name in &list {
        let (word, style) = label(name);
        let files = files_of(name);
        let _ = writeln!(
            out,
            "{style}{word:<9}{style:#}  {:<10}{BOLD}{:<width$}{BOLD:#}  {DIM}{files}{DIM:#}",
            name.ecosystem.label(),
            name.name,
        );
        if word != "PUBLIC" {
            for line in why(name) {
                let _ = writeln!(out, "{:<9}  {DIM}{line}{DIM:#}", "");
            }
        }
    }
    if !list.is_empty() {
        out.push('\n');
    }
    for m in mirrors {
        let _ = writeln!(
            out,
            "{YELLOW}note{YELLOW:#}  {} is a mirror or proxy of {}: {} of its {} names are public there too",
            clean(&m.host),
            m.ecosystem.label(),
            m.public,
            m.total
        );
    }
    for (file, notes) in &found.notes {
        for note in notes {
            let _ = writeln!(out, "{YELLOW}note{YELLOW:#}  {}: {note}", clean(file));
        }
    }
    for error in &found.errors {
        let _ = writeln!(out, "{RED}error{RED:#} {}", clean(error));
    }
    let count = |f: &dyn Fn(&Name) -> bool| names.iter().filter(|n| f(n)).count();
    let claimable = count(&|n| n.claimable());
    let both = count(&|n| n.on_both());
    let held = count(&|n| n.status == Status::Held);
    let unknown = count(&|n| matches!(n.status, Status::Unknown(_)));
    let mut parts = Vec::new();
    if claimable > 0 {
        parts.push(format!("{RED}{claimable} claimable{RED:#}"));
    }
    if both > 0 {
        parts.push(format!("{YELLOW}{both} on both registries{YELLOW:#}"));
    }
    if held > 0 {
        parts.push(format!("{MAGENTA}{held} held after a report{MAGENTA:#}"));
    }
    if unknown > 0 {
        parts.push(format!("{unknown} not checked"));
    }
    if !found.errors.is_empty() {
        parts.push("not everything could be read".into());
    }
    if parts.is_empty() {
        parts.push(format!("{GREEN}nothing anyone else could claim{GREEN:#}"));
    }
    let _ = writeln!(
        out,
        "{} name{} in {files} file{}: {}",
        names.len(),
        if names.len() == 1 { "" } else { "s" },
        if files == 1 { "" } else { "s" },
        parts.join(", ")
    );
    out
}

pub fn json(names: &[Name], mirrors: &[Mirror], found: &Found, files: usize) -> Value {
    let list: Vec<Value> = names
        .iter()
        .map(|n| {
            let (status, detail) = match &n.status {
                Status::Claimable(note) => ("claimable", json!(note)),
                Status::ScopeTaken(scope) => ("scope-taken", json!(scope)),
                Status::Held => ("held", Value::Null),
                Status::Taken if n.on_both() => ("on-both", Value::Null),
                Status::Taken => ("public", Value::Null),
                Status::Refused(why) => ("refused", json!(why)),
                Status::Here => ("local", Value::Null),
                Status::Unknown(why) => ("unknown", json!(why)),
            };
            json!({
                "ecosystem": n.ecosystem.label(),
                "name": n.name,
                "status": status,
                "detail": detail,
                "files": n.files,
                "private_source": n.private,
                "published_privately": n.own,
                "only_taken_from": n.protected,
                "lock_file_shows_public": n.locked_public,
            })
        })
        .collect();
    json!({
        "files": files,
        "names": list,
        "notes": found.notes,
        "mirrors": mirrors.iter().map(|m| json!({
            "ecosystem": m.ecosystem.label(),
            "host": m.host,
            "public": m.public,
            "total": m.total,
        })).collect::<Vec<_>>(),
        "errors": found.errors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(n: &str, status: Status, private: Option<&str>) -> Name {
        Name {
            ecosystem: Ecosystem::Npm,
            name: n.into(),
            files: vec!["package.json".into()],
            private: private.map(Into::into),
            own: false,
            protected: None,
            locked_public: false,
            mirror: false,
            status,
        }
    }

    #[test]
    fn findings_come_first_and_public_names_only_with_all() {
        let names = [
            name("react", Status::Taken, None),
            name("@acme/ui", Status::Taken, Some("npm.acme.internal")),
            name("@acme/core", Status::Claimable(None), None),
        ];
        let found = Found::default();
        let plain = anstream::adapter::strip_str(&text(&names, &[], &found, 1, false)).to_string();
        assert!(plain.starts_with("CLAIMABLE  npm       @acme/core"), "{plain}");
        assert!(plain.contains("anyone can create the @acme scope"));
        assert!(plain.contains("ON BOTH"));
        assert!(!plain.contains("react"));
        assert!(plain.ends_with("3 names in 1 file: 1 claimable, 1 on both registries\n"));
        let all = anstream::adapter::strip_str(&text(&names, &[], &found, 1, true)).to_string();
        assert!(all.contains("PUBLIC     npm       react"));
        assert_eq!(json(&names, &[], &found, 1)["names"][1]["status"], "on-both");
        assert_eq!(clean("a\x1b[2J\u{202e}b"), "a[2Jb");
    }
}
