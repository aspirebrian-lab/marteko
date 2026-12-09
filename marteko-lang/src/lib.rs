//! The Marteko language: easy to read, easy to write, compiled to Rust.
//!
//! ```text
//! .mko text --lexer--> lines of tokens --parser--> tree --compiler--> Rust
//! ```
//!
//! - `lexer.rs`: text into words, numbers, texts and lines with indentation
//! - `parser.rs`: lines into a tree of types, functions and statements
//! - `compiler.rs`: strict checks, and Rust code for everything that passes
//! - `colours.rs`: the colours of an example on a page
//! - `analysis.rs`: for editors: what a name means, and where it was made
//! - `error.rs`: errors with the line, a marker, and a suggestion

pub mod analysis;
mod architecture;
pub mod colours;
pub mod compiler;
pub mod error;
pub mod lexer;
pub mod parser;

pub use error::Error;

/// Compiles one `.mko` file into the text of a Rust program.
pub fn compile(source: &str, file: &str) -> Result<String, Error> {
    compile_files(&[(file.to_string(), source.to_string())])
}

/// Compiles a program made of several `.mko` files: `(file name, source)`.
/// The first file is the start file, the only one that may have loose code.
/// An error says in `file` which file it is in.
pub fn compile_files(files: &[(String, String)]) -> Result<String, Error> {
    compile_app(files).map(|c| c.rust)
}

/// The tests of a program, as a Rust program that runs them. `None` when there
/// are none.
pub fn compile_tests(files: &[(String, String)]) -> Result<Option<compiler::Compiled>, Error> {
    let (_, programs) = analysis::read(files)?;
    let sources = files.iter().map(|(_, text)| text.clone()).collect();
    let compiled = compiler::compile_tests(&programs, sources)?;
    Ok(programs.iter().any(|(_, p)| !p.tests.is_empty()).then_some(compiled))
}

/// Like [`compile_files`], and also says whether the program is a page app
/// (a library for the browser) or a program (with `main`).
pub fn compile_app(files: &[(String, String)]) -> Result<compiler::Compiled, Error> {
    let (_, programs) = analysis::read(files)?;
    compiler::compile(&programs)
}
