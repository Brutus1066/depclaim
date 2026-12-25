//! Prints the names that depclaim reads from each file, without asking anyone:
//! the file, the registry, the name and what the file says about its source.
//! tests/compare.py uses it.

use depclaim::manifest::{Found, Place, kind, read};
use std::path::Path;

fn main() {
    for file in std::env::args().skip(1) {
        let Some(kind) = kind(Path::new(&file)) else { continue };
        let text = String::from_utf8(std::fs::read(&file).unwrap()).unwrap();
        let mut found = Found::default();
        read(kind, &text, Place { file: file.clone(), project: String::new() }, &mut found);
        for dep in &found.deps {
            println!("{file}\t{}\t{}\t{:?}", dep.ecosystem.label(), dep.name, dep.source);
        }
        for error in &found.errors {
            println!("{file}\terror\t{error}\t");
        }
    }
}
