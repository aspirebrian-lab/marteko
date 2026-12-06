//! The BLAST language: easy to read, easy to write, compiled to Rust.
//!
//! ```text
//! .blast text --lexer--> lines of tokens --parser--> tree --compiler--> Rust
//! ```
//!
//! - `lexer.rs`: text into words, numbers, texts and lines with indentation
//! - `parser.rs`: lines into a tree of types, functions and statements
//! - `compiler.rs`: strict checks, and Rust code for everything that passes
//! - `error.rs`: errors with the line, a marker, and a suggestion

pub mod compiler;
pub mod error;
pub mod lexer;
pub mod parser;

pub use error::Error;

/// Compiles one `.blast` file into the text of a Rust program.
pub fn compile(source: &str, file: &str) -> Result<String, Error> {
    compile_files(&[(file.to_string(), source.to_string())])
}

/// Compiles a program made of several `.blast` files: `(file name, source)`.
/// The first file is the start file, the only one that may have loose code.
/// An error says in `file` which file it is in.
pub fn compile_files(files: &[(String, String)]) -> Result<String, Error> {
    compile_app(files).map(|c| c.rust)
}

/// Like [`compile_files`], and also says whether the program is a page app
/// (a library for the browser) or a program (with `main`).
pub fn compile_app(files: &[(String, String)]) -> Result<compiler::Compiled, Error> {
    let mut programs = Vec::new();
    for (name, source) in files {
        let lines = lexer::lex(source).map_err(|e| e.in_file(name))?;
        let program = parser::parse(&lines).map_err(|e| e.in_file(name))?;
        programs.push((name.clone(), program));
    }
    compiler::compile(&programs)
}
