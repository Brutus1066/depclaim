use anstream::{eprintln, print};
use clap::Parser;
use depclaim::http::{Https, MAX_BODY, Web, get_patiently};
use depclaim::manifest::{self, Found};
use depclaim::{report, scan};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

/// Which of your dependency names could someone else claim on npm, PyPI,
/// RubyGems or Packagist?
///
/// Reads package.json, npm/yarn/pnpm lock files, .npmrc, requirements*.txt,
/// pyproject.toml, Pipfile(.lock), Gemfile(.lock) and composer.json/.lock in
/// the given folders, then asks each public registry about every name.
///
/// Exit status: 0 nothing to fix, 1 something claimable, held or on both
/// registries, 2 some names or files could not be checked.
#[derive(Parser)]
#[command(version, about, long_about)]
struct Cli {
    /// Folders, files or https:// addresses of manifest files [default: .]
    targets: Vec<String>,
    /// Also list the names that are fine.
    #[arg(long)]
    all: bool,
    /// Print JSON instead of text.
    #[arg(long)]
    json: bool,
}

fn fetch(web: &dyn Web, url: &str) -> Result<(String, String), String> {
    let mut url = url.to_string();
    for _ in 0..5 {
        let reply = get_patiently(web, &url, &[], MAX_BODY, &[Duration::from_secs(2)])?;
        match reply.status {
            200 => {
                let path = url.split(['?', '#']).next().unwrap_or("");
                let file = path.rsplit('/').next().unwrap_or("").to_string();
                return Ok((file, String::from_utf8_lossy(&reply.body).into_owned()));
            }
            301 | 302 | 303 | 307 | 308 => {
                let to = reply.location.ok_or("a redirect without a destination")?;
                url = if to.starts_with("http") {
                    to
                } else if to.starts_with('/') {
                    let origin_end = url.find("://").map_or(0, |i| i + 3);
                    let host_end = url[origin_end..]
                        .find('/')
                        .map_or(url.len(), |i| i + origin_end);
                    format!("{}{to}", &url[..host_end])
                } else {
                    return Err(format!("an unusual redirect to {to}"));
                };
            }
            status => return Err(format!("the server answered {status}")),
        }
    }
    Err("too many redirects".into())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let targets = if cli.targets.is_empty() {
        vec![".".to_string()]
    } else {
        cli.targets
    };
    let web = Https::new(Duration::from_secs(60), true);
    let mut found = Found::default();
    let mut files = 0;
    for target in &targets {
        if target.starts_with("https://") || target.starts_with("http://") {
            match fetch(&web, target) {
                Ok((file, text)) => match manifest::kind(Path::new(&file)) {
                    Some(kind) => {
                        files += 1;
                        manifest::read(kind, &text, target, &mut found);
                    }
                    None => found.errors.push(format!(
                        "{target}: the address must end in a file name depclaim reads, such as package.json"
                    )),
                },
                Err(why) => found.errors.push(format!("{target}: {why}")),
            }
            continue;
        }
        let root = PathBuf::from(target);
        match scan::files(&root) {
            Ok(paths) => {
                files += paths.len();
                let base = if root.is_file() {
                    root.parent().unwrap_or(Path::new(""))
                } else {
                    &root
                };
                scan::read_files(&paths, base, &mut found);
            }
            Err(why) => found.errors.push(why),
        }
    }
    if files == 0 && found.errors.is_empty() {
        eprintln!("No manifests found in {}.", targets.join(", "));
        return ExitCode::from(2);
    }
    let mut names = scan::names(&found);
    scan::check_all(&web, &mut names);
    let mirrors = scan::find_mirrors(&mut names);
    if cli.json {
        let value = report::json(&names, &mirrors, &found, files);
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_default()
        );
    } else {
        print!("{}", report::text(&names, &mirrors, &found, files, cli.all));
    }
    let bad = names
        .iter()
        .any(|n| n.claimable() || n.on_both() || n.status == depclaim::registry::Status::Held);
    let incomplete = !found.errors.is_empty()
        || names
            .iter()
            .any(|n| matches!(n.status, depclaim::registry::Status::Unknown(_)));
    ExitCode::from(if bad {
        1
    } else if incomplete {
        2
    } else {
        0
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_command_line_is_well_formed() {
        use clap::CommandFactory;
        super::Cli::command().debug_assert();
    }
}
