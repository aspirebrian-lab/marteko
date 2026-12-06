// Prints the Rust for a .blast file, or the error. Used while developing:
//   cargo run -p blast-lang --example compile -- file.blast
fn main() {
    let path = std::env::args().nth(1).expect("give a .blast file");
    let source = std::fs::read_to_string(&path).unwrap();
    match blast_lang::compile(&source, &path) {
        Ok(rust) => print!("{rust}"),
        Err(e) => {
            eprint!("{}", e.render(&path, &source));
            std::process::exit(1);
        }
    }
}
