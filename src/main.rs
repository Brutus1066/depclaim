use clap::Parser;
use depclaim::http::{Https, MAX_BODY, Web, get_patiently};
use depclaim::manifest::{self, Found, Place};
use depclaim::registry::Status;
use depclaim::{demo, report, scan};
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

/// Which of your dependency names could someone else claim on npm, PyPI,
/// RubyGems, Packagist or NuGet?
///
/// Reads the manifests, lock files and registry settings in the given folders,
/// then asks the public registry about each name once.
#[derive(Parser)]
#[command(
    version,
    about,
    after_help = "\
Examples:
  depclaim                          this folder and everything below it
  depclaim ~/code/shop api/requirements.txt
  depclaim https://shop.example.com/package.json
  depclaim --ignore '@ourscope/*'   names you know are safe
  depclaim --demo                   a made-up project, nothing is sent

Exit codes:
  0  nothing anyone else could claim
  1  a name is claimable, held, or on both registries
  2  some names or files could not be checked"
)]
struct Cli {
    /// Folders, files or https:// addresses of manifest files [default: .]
    targets: Vec<String>,
    /// Also list the names that are fine
    #[arg(long)]
    all: bool,
    /// Also ask about names that a lock file shows were public when it was written
    #[arg(long)]
    every: bool,
    /// Leave out a name; `*` at the end fits anything. Can be repeated
    #[arg(long, value_name = "NAME")]
    ignore: Vec<String>,
    /// Print JSON instead of text
    #[arg(long)]
    json: bool,
    /// Show what depclaim finds in a made-up project
    #[arg(long, conflicts_with_all = ["targets", "every", "ignore"])]
    demo: bool,
}

/// The file name in the last address, and the text.
fn fetch(web: &dyn Web, url: &str) -> Result<(String, String), String> {
    let mut url = url.to_string();
    for _ in 0..5 {
        let reply = get_patiently(web, &url, &[], MAX_BODY, &[Duration::from_secs(2)])?;
        match reply.status {
            200 => {
                let path = url.split(['?', '#']).next().unwrap_or("");
                return Ok((path.rsplit('/').next().unwrap_or("").to_string(), scan::decode(&reply.body)));
            }
            301 | 302 | 303 | 307 | 308 => {
                let to = reply.location.ok_or("a redirect without a destination")?;
                url = if to.starts_with("https://") {
                    to
                } else if to.starts_with('/') && !to.starts_with("//") {
                    let host = url["https://".len()..].split('/').next().unwrap_or("");
                    format!("https://{host}{to}")
                } else {
                    return Err(format!("it sends us on to {to}, which depclaim does not follow"));
                };
            }
            status => return Err(format!("the server answered {status}")),
        }
    }
    Err("too many redirects".into())
}

/// Reads one target, and returns how many files that were.
fn read(web: &dyn Web, target: &str, is_only: bool, found: &mut Found) -> usize {
    if target.starts_with("http://") {
        found.errors.push(format!("{target}: the address must start with https://"));
        return 0;
    }
    if !target.starts_with("https://") {
        let root = Path::new(target);
        let folder = target.replace('\\', "/");
        let prefix = match (is_only, root.is_file()) {
            (true, _) => String::new(),
            (false, true) => folder.rsplit_once('/').map_or(String::new(), |(f, _)| format!("{f}/")),
            (false, false) => format!("{}/", folder.trim_end_matches('/')),
        };
        return scan::folder(root, &prefix, found);
    }
    let result = fetch(web, target).and_then(|(file, text)| {
        let kind = manifest::kind(Path::new(&file)).ok_or("the address must end in a file name depclaim reads, such as package.json")?;
        manifest::read(kind, &text, Place { file: target.into(), project: target.into() }, found);
        found.includes.clear();
        Ok(1)
    });
    result.unwrap_or_else(|why| {
        found.errors.push(format!("{target}: {why}"));
        0
    })
}

fn main() -> ExitCode {
    // Windows leaves "*" to the program.
    let cli = Cli::parse_from(wild::args_os());
    let https = Https::new(Duration::from_secs(60));
    let web: &dyn Web = if cli.demo { &demo::Registries } else { &https };
    let targets = if cli.targets.is_empty() { vec![".".to_string()] } else { cli.targets };
    let mut found = Found::default();
    let files = if cli.demo { demo::files(&mut found) } else { targets.iter().map(|t| read(web, t, targets.len() == 1, &mut found)).sum() };
    if files == 0 && found.errors.is_empty() {
        anstream::eprintln!("error: no manifests found in {}", report::clean(&targets.join(", ")));
        return ExitCode::from(2);
    }
    let mut names = scan::names(&found, &cli.ignore);
    if names.len() > 200 && std::io::stderr().is_terminal() {
        eprintln!("Checking {} names ...", names.len());
    }
    scan::check(web, &mut names, cli.every);
    let mirrors = scan::find_mirrors(&mut names);
    let shown = if cli.json {
        format!("{:#}\n", report::json(&names, &mirrors, &found, files))
    } else {
        let head = if cli.demo { "DEMO: the project and the registries are made up.\n\n" } else { "" };
        head.to_string() + &report::text(&names, &mirrors, &found, files, cli.all)
    };
    // A reader that went away, such as `head`, is no reason to complain.
    let _ = anstream::stdout().write_all(shown.as_bytes());
    let is_incomplete = !found.errors.is_empty() || names.iter().any(|n| matches!(n.status, Status::Unknown(_)));
    ExitCode::from(if names.iter().any(|n| n.is_finding()) { 1 } else { 2 * u8::from(is_incomplete) })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_command_line_is_well_formed() {
        use clap::CommandFactory;
        super::Cli::command().debug_assert();
    }
}
