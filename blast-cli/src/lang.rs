//! `blast run`, `blast check` and `blast rust`: the BLAST language.

use std::path::Path;
use std::process::Command;

/// Reads the start file and every other `.blast` file in its folder
/// (classes often live in their own file): `(file name, text)`, start first.
pub fn read_files(start: &Path) -> Result<Vec<(String, String)>, String> {
    let name = |p: &Path| {
        p.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("?")
            .to_string()
    };
    let read = |p: &Path| {
        std::fs::read_to_string(p).map_err(|e| format!("Cannot read {}: {e}", p.display()))
    };
    let mut files = vec![(name(start), read(start)?)];
    let dir = start
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut others: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("Cannot read the folder {}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "blast") && name(p) != files[0].0)
        .collect();
    others.sort();
    for other in others {
        files.push((name(&other), read(&other)?));
    }
    Ok(files)
}

/// A compiler error as the user sees it: the line, a marker and a suggestion.
pub fn render(e: &blast_lang::Error, files: &[(String, String)]) -> String {
    let file = e.file.clone().unwrap_or_else(|| files[0].0.clone());
    let source = files
        .iter()
        .find(|(n, _)| *n == file)
        .map(|(_, s)| s.as_str())
        .unwrap_or("");
    e.render(&file, source)
}

/// Reads and compiles a program. On an error, prints it nicely.
fn compile(path: &str) -> Result<String, String> {
    if !path.ends_with(".blast") {
        return Err(format!("`{path}` is not a .blast file"));
    }
    let files = read_files(Path::new(path))?;
    let compiled = blast_lang::compile_app(&files).map_err(|e| {
        eprintln!();
        eprint!("{}", render(&e, &files));
        "The program was not run. Fix the line above and try again.".to_string()
    })?;
    Ok(compiled.rust)
}

/// `blast check hello.blast`: only the checks.
pub fn check(path: &str) -> Result<(), String> {
    compile(path)?;
    println!("  {path}: no problems found.");
    Ok(())
}

/// `blast rust hello.blast`: shows the Rust code BLAST makes.
pub fn rust(path: &str) -> Result<(), String> {
    print!("{}", compile(path)?);
    Ok(())
}

/// `blast run hello.blast`: check, turn into Rust, build and run.
pub fn run(path: &str) -> Result<(), String> {
    let rust = compile(path)?;
    if rust.contains("::blast::main!(") {
        return Err(format!(
            "{path} is a page, for the browser. Run `blast dev` in its folder instead."
        ));
    }
    let file = Path::new(path);
    let dir = file
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("program");
    let crate_name: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();

    // The generated Rust project lives in a hidden folder next to the file.
    let project = dir.join(".blast").join(stem);
    std::fs::create_dir_all(project.join("src")).map_err(|e| e.to_string())?;
    let manifest = format!(
        "[package]\nname = \"blast-{crate_name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n"
    );
    write_if_changed(&project.join("Cargo.toml"), &manifest)?;
    write_if_changed(&project.join("src").join("main.rs"), &rust)?;

    let status = Command::new("cargo")
        .args(["run", "--quiet", "--manifest-path"])
        .arg(project.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", dir.join(".blast").join("target"))
        .status()
        .map_err(|e| format!("Cannot run cargo: {e}"))?;
    if !status.success() {
        return Err("The program stopped with an error. If Rust reported a problem in main.rs, that is a bug in BLAST itself: please share it.".into());
    }
    Ok(())
}

/// Only rewrite files that changed, so Rust does not rebuild for nothing.
pub fn write_if_changed(path: &Path, content: &str) -> Result<(), String> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    std::fs::write(path, content).map_err(|e| format!("Cannot write {}: {e}", path.display()))
}

/// For `blast dev` and `blast build` in a BLAST app: compiles the `.blast`
/// files into a hidden Rust project in `.blast/app`. On an error, returns it
/// as the user should see it.
pub fn generate_app(config: &crate::config::Config) -> Result<(), String> {
    let start = config.start.as_ref().expect("a BLAST app has a start file");
    if !start.exists() {
        return Err(format!(
            "{} is missing. A BLAST app starts in this file (set `start` in Blast.toml to use another).",
            start.display()
        ));
    }
    let files = read_files(start)?;
    let compiled = blast_lang::compile_app(&files).map_err(|e| render(&e, &files))?;
    if !compiled.page {
        return Err(format!(
            "{} is not a page. Start it with `page` and a name, like `page Home`, and add a `show` block.",
            files[0].0
        ));
    }
    let dir = &config.crate_dir;
    std::fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
    let manifest = format!(
        r#"# Made by BLAST from your .blast files. Do not edit.
[package]
name = "{name}"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
blast = {{ path = '{framework}' }}

[workspace]

[profile.release]
opt-level = 3
lto = true
codegen-units = 1
panic = "abort"
strip = true
"#,
        name = config.lib_name.replace('_', "-"),
        framework = crate::new::framework_path().display()
    );
    write_if_changed(&dir.join("Cargo.toml"), &manifest)?;
    write_if_changed(&dir.join("src").join("lib.rs"), &compiled.rust)?;
    Ok(())
}
