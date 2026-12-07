//! The `blast` command.
//!
//! ```text
//! blast new <name>   create a new BLAST app in a new folder (--rust: a Rust app)
//! blast dev          build, serve and reload on every change
//! blast build        build an optimised app into dist/
//! blast run <file>   run a .blast program
//! blast test         run the tests of a program
//! blast publish      make a container image of a program
//! ```
//!
//! Install it once from the BLAST folder: `cargo install --path blast-cli`.

mod build;
mod config;
mod dev;
mod image;
mod lang;
mod linux;
mod lsp;
mod new;
mod publish;
mod registry;
mod server;

use std::process::ExitCode;

const HELP: &str = "\
BLAST: a readable language and a fast frontend framework

Usage:
  blast new <name>    Create a new app in the folder <name>, written in BLAST
  blast new <name> --rust   The same, written in Rust
  blast dev           Build the app, serve it, and reload on every change
  blast build         Build an optimised version into dist/

  blast run <file>    Check a .blast program, turn it into Rust and run it
  blast test          Run every `test` in this folder (or: blast test <folder>)
  blast publish <file>   Make a container image for Linux, without Docker (--arm: for ARM)
  blast publish <file> to <address>   The same, and send it: shop.azurecr.io/shop:1
  blast check <file>  Only check a .blast program (add --json for editors)
  blast rust <file>   Show the Rust code BLAST makes from a .blast program
  blast lsp           For editors: errors, hover and go to definition
  blast help          Show this help

Run `blast dev` and `blast build` inside an app folder (where Blast.toml is).";

fn main() -> ExitCode {
    if let Some(done) = linux::play() {
        return done;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("new") => {
            let rust = args.iter().any(|a| a == "--rust");
            match args.iter().skip(1).find(|a| !a.starts_with("--")) {
                Some(name) => new::run(name, rust),
                None => Err("Give the app a name: blast new my-app".into()),
            }
        }
        Some("dev") => dev::run(),
        Some("build") => build::run(),
        Some("publish") => publish::run(&args[1..]),
        Some("lsp") => lsp::run(),
        Some("check") if args.iter().any(|a| a == "--json") => {
            match args.iter().skip(1).find(|a| !a.starts_with("--")) {
                Some(file) => {
                    lang::check_json(file);
                    Ok(())
                }
                None => Err("Which file? For example: blast check --json hello.blast".into()),
            }
        }
        Some("test") => lang::test(args.get(1).map_or(".", String::as_str)),
        Some(cmd @ ("run" | "check" | "rust")) => match args.get(1) {
            Some(file) => match cmd {
                "run" => lang::run(file),
                "check" => lang::check(file),
                _ => lang::rust(file),
            },
            None => Err(format!("Which file? For example: blast {cmd} hello.blast")),
        },
        Some("--version" | "-V") => {
            println!("blast {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        None | Some("help" | "--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        Some(other) => Err(format!("Unknown command `{other}`.\n\n{HELP}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("\nerror: {message}");
            ExitCode::FAILURE
        }
    }
}
