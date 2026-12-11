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

/// Taints from outside the program cannot move the cursor or hide text.
pub fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn why(name: &Name) -> Vec<String> {
    let registry = name.ecosystem.label();
    let mut lines = Vec::new();
    match &name.status {
        Status::Claimable => {
            let scope = name.name.split_once('/').map(|(s, _)| s);
            lines.push(match (name.ecosystem, scope) {
                (Ecosystem::Npm, Some(scope)) => {
                    format!("anyone can create the {scope} scope on npm and publish this")
                }
                (Ecosystem::Packagist, Some(vendor)) => {
                    format!("anyone can take the {vendor} vendor on Packagist and publish this")
                }
                _ => format!("anyone can publish this name on {registry}"),
            });
        }
        Status::ScopeTaken(scope) => {
            lines.push(format!(
                "free, but only the owners of {scope} can publish it"
            ));
        }
        Status::Held => lines.push(format!(
            "{registry} holds this name empty after a report: what was there was malicious"
        )),
        Status::Refused(why) => lines.push(format!("free, but {why}")),
        Status::Unknown(why) => lines.push(format!("could not check: {why}")),
        Status::Taken if name.on_both() => lines.push(format!(
            "{registry} has a public package with this name: make sure it is yours"
        )),
        Status::Taken => {}
    }
    if name.own {
        lines.push(format!(
            "a package here is published under this name to {}",
            name.private.as_deref().unwrap_or("a private registry")
        ));
    } else if let Some(host) = name
        .private
        .as_ref()
        .filter(|h| name.protected.as_ref() != Some(*h))
    {
        if name.mirror && name.claimable() {
            lines.push(format!(
                "comes from {host}, which also serves public packages: if it looks on {} for names it lacks, a copy published there can win",
                name.ecosystem.label()
            ));
        } else {
            lines.push(format!("comes from {host}"));
        }
    }
    if let Some(host) = &name.protected
        && (name.claimable() || name.on_both())
    {
        lines.push(format!(
            "an .npmrc here sends its scope to {host}, which protects installs that use it"
        ));
    }
    lines
}

fn label(name: &Name) -> (&'static str, Style) {
    match &name.status {
        Status::Claimable => ("CLAIMABLE", RED),
        Status::Held => ("HELD", MAGENTA),
        Status::Taken if name.on_both() => ("ON BOTH", YELLOW),
        Status::Unknown(_) => ("UNCHECKED", DIM),
        Status::ScopeTaken(_) | Status::Refused(_) => ("SCOPED", GREEN),
        Status::Taken => ("PUBLIC", GREEN),
    }
}

/// Worth a line without --all.
pub fn shown(name: &Name) -> bool {
    matches!(
        name.status,
        Status::Claimable | Status::Held | Status::Unknown(_)
    ) || name.on_both()
}

pub fn text(names: &[Name], mirrors: &[Mirror], found: &Found, files: usize, all: bool) -> String {
    let mut out = String::new();
    let mut list: Vec<&Name> = names.iter().filter(|n| all || shown(n)).collect();
    let rank = |n: &Name| match (&n.status, n.on_both()) {
        (Status::Claimable, _) => 0,
        (_, true) => 1,
        (Status::Held, _) => 2,
        (Status::Unknown(_), _) => 3,
        _ => 4,
    };
    list.sort_by_key(|n| rank(n));
    let width = list
        .iter()
        .map(|n| n.name.chars().count())
        .max()
        .unwrap_or(0)
        .min(48);
    for name in &list {
        let (word, style) = label(name);
        let files = name
            .files
            .iter()
            .map(|f| clean(f))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            out,
            "{style}{word:<9}{style:#}  {:<10}{BOLD}{:<width$}{BOLD:#}  {DIM}{files}{DIM:#}",
            name.ecosystem.label(),
            clean(&name.name),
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
    if parts.is_empty() {
        parts.push(format!("{GREEN}nothing anyone else could claim{GREEN:#}"));
    }
    let _ = writeln!(
        out,
        "{} names in {files} file{}: {}",
        names.len(),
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
                Status::Claimable => ("claimable", Value::Null),
                Status::ScopeTaken(scope) => ("scope-taken", json!(scope)),
                Status::Held => ("held", Value::Null),
                Status::Taken if n.on_both() => ("on-both", Value::Null),
                Status::Taken => ("public", Value::Null),
                Status::Refused(why) => ("refused", json!(why)),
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
                "npmrc_scope_registry": n.protected,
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
            name("@acme/core", Status::Claimable, None),
        ];
        let found = Found::default();
        let plain = anstream::adapter::strip_str(&text(&names, &[], &found, 1, false)).to_string();
        assert!(
            plain.starts_with("CLAIMABLE  npm       @acme/core"),
            "{plain}"
        );
        assert!(plain.contains("anyone can create the @acme scope"));
        assert!(plain.contains("ON BOTH"));
        assert!(!plain.contains("react"));
        assert!(plain.ends_with("3 names in 1 file: 1 claimable, 1 on both registries\n"));
        let all = anstream::adapter::strip_str(&text(&names, &[], &found, 1, true)).to_string();
        assert!(all.contains("PUBLIC     npm       react"));
        assert_eq!(
            json(&names, &[], &found, 1)["names"][1]["status"],
            "on-both"
        );
        assert_eq!(clean("a\x1b[2Jb"), "a[2Jb");
    }
}
