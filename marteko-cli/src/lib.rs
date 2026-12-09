//! The `marteko` command, and `mko`, which is the same.
//!
//! ```text
//! marteko new <name>   create a new Marteko app in a new folder (--rust: a Rust app)
//! marteko dev          build, serve and reload on every change
//! marteko build        build an optimised app into dist/
//! marteko run <file>   run a .mko program
//! marteko test         run the tests of a program
//! marteko publish      make a container image of a program
//! marteko backup       make a copy of everything in MartekoDB
//! marteko restore      put that copy back
//! marteko export       write every list to a file that others can read
//! marteko import       put such files in a database, of any kind
//! marteko data         look at the data in your browser
//! ```
//!
//! Install it once from the Marteko folder: `cargo install --path marteko-cli`.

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
Marteko: a readable language and a fast frontend framework

Usage:
  marteko new <name>    Create a new app in the folder <name>, written in Marteko
  marteko new <name> --rust   The same, written in Rust
  marteko new <name> --board  A full-stack project board written in Marteko
  marteko dev           Build the app, serve it, and reload on every change
  marteko build         Build an optimised version into dist/

  marteko run <file>    Check a .mko program, turn it into Rust and run it
  marteko test          Run every `test` in this folder (or: marteko test <folder>)
  marteko publish <file>   Make a container image for Linux, without Docker (--arm: for ARM)
  marteko publish <file> to <address>   The same, and send it: shop.azurecr.io/shop:1
  marteko data          See the data of this program in your browser, and ask it something
  marteko backup to <file>   Copy everything in the MartekoDB of this program, also while it runs
  marteko restore <file>   Put that copy back. The old data stays, under another name
  marteko export to <folder>   Write every list of any database to a JSON file (as csv: to a CSV file)
  marteko import from <folder>   Add what is in those files to the database
  marteko check <file>  Only check a .mko program (add --json for editors)
  marteko rust <file>   Show the Rust code Marteko makes from a .mko program
  marteko lsp           For editors: errors, hover and go to definition
  marteko help          Show this help

`mko` is the same command, with less to type.

Run `marteko dev` and `marteko build` inside an app folder (where Marteko.toml is), and
`marteko data`, `backup`, `restore`, `export` and `import` in the folder of a server. MARTEKO_ENV says which environment.";

pub fn main() -> ExitCode {
    if let Some(done) = linux::play() {
        return done;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("new") => {
            let rust = args.iter().any(|a| a == "--rust");
            let board = args.iter().any(|a| a == "--board");
            match args.iter().skip(1).find(|a| !a.starts_with("--")) {
                Some(_) if rust && board => Err("Choose one starter: --rust or --board".into()),
                Some(name) => new::run(name, rust, board),
                None => Err("Give the app a name: marteko new my-app".into()),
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
                None => Err("Which file? For example: marteko check --json hello.mko".into()),
            }
        }
        Some("backup") if args.len() != 3 || args[1] != "to" => Err("Write it like `marteko backup to shop.backup`".into()),
        Some("restore") if args.len() != 2 => Err("Write it like `marteko restore shop.backup`".into()),
        Some("export") if args.get(1).is_none_or(|w| w != "to") || !(args.len() == 3 || (args.len() == 5 && args[3] == "as" && args[4] == "csv")) => {
            Err("Write it like `marteko export to shop-data`, or `marteko export to shop-data as csv`".into())
        }
        Some("import") if args.len() != 3 || args[1] != "from" => Err("Write it like `marteko import from shop-data`".into()),
        Some("data") if args.len() != 1 => Err("Write only `marteko data`, in the folder of a server".into()),
        Some("data" | "backup" | "restore" | "export" | "import") => lang::tool(&args),
        Some("test") => lang::test(args.get(1).map_or(".", String::as_str)),
        Some(cmd @ ("run" | "check" | "rust")) => match args.get(1) {
            Some(file) => match cmd {
                "run" => lang::run(file),
                "check" => lang::check(file),
                _ => lang::rust(file),
            },
            None => Err(format!("Which file? For example: marteko {cmd} hello.mko")),
        },
        Some("--version" | "-V") => {
            println!("marteko {}", env!("CARGO_PKG_VERSION"));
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
