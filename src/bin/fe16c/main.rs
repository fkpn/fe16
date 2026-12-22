//! fe16c: the console version of Fe16, for Windows Terminal and other terminals.

mod app;
mod menu;
mod prompt;
mod screen;
mod term;

use std::path::PathBuf;

const USAGE: &str = "\
Usage: fe16c [FILE]

Fe16 hex editor for the terminal. Press F1 inside for the keyboard shortcuts.";

fn main() {
    let mut file: Option<PathBuf> = None;
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("-h" | "--help" | "/?") => {
                println!("{USAGE}");
                return;
            }
            Some("-V" | "--version") => {
                println!("fe16c {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            _ if file.is_none() => file = Some(PathBuf::from(arg)),
            _ => {
                eprintln!("fe16c: only one file can be opened.\n\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    let term = match term::Term::new() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("fe16c: {e}");
            std::process::exit(2);
        }
    };
    // `run` drops the terminal, restoring the console, before we exit.
    let code = app::run(term, file);
    std::process::exit(code);
}
