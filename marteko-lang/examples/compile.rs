// Prints the Rust for a .mko file, or the error. Used while developing:
//   cargo run -p marteko-lang --example compile -- file.mko
fn main() {
    let path = std::env::args().nth(1).expect("give a .mko file");
    let source = std::fs::read_to_string(&path).unwrap();
    match marteko_lang::compile(&source, &path) {
        Ok(rust) => print!("{rust}"),
        Err(e) => {
            eprint!("{}", e.render(&path, &source));
            std::process::exit(1);
        }
    }
}
