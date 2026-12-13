//! `cargo run -p marteko-bench --release`: measures Marteko against Rust and C.
//!
//! Every folder in `benchmarks/` is one task, written three times:
//! `<name>.mko`, `<name>.rs` and `<name>.c`. This program builds all three
//! with full optimisation, checks that they print exactly the same, runs each
//! a few times and prints the fastest time of each.
//!
//! Give names to run only some: `cargo run -p marteko-bench --release -- fib`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const RUNS: usize = 5;

fn main() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = here.parent().unwrap().join("target").join("bench");
    let only: Vec<String> = std::env::args().skip(1).collect();
    let c_compiler = find_c_compiler();

    let mut tasks: Vec<PathBuf> = std::fs::read_dir(here)
        .expect("benchmarks folder")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| p.join(n).with_extension("mko").exists() && n != "server"))
        .filter(|p| only.is_empty() || only.iter().any(|o| p.ends_with(o)))
        .collect();
    tasks.sort();

    println!();
    println!(
        "  {:<10} {:>10} {:>10} {:>10}   Marteko vs Rust",
        "task", "Marteko", "Rust", "C"
    );
    println!("  {}", "-".repeat(64));
    let mut failed = false;
    for task in &tasks {
        let name = task.file_name().unwrap().to_string_lossy().to_string();
        let dir = out.join(&name);
        std::fs::create_dir_all(&dir).unwrap();
        let result = (|| -> Result<(), String> {
            let marteko = build_marteko(task, &name, &dir)?;
            let rust = build_rust(&task.join(format!("{name}.rs")), &dir.join(exe("rust")))?;
            let c = match &c_compiler {
                Some(cc) => Some(build_c(
                    cc,
                    &task.join(format!("{name}.c")),
                    &dir.join(exe("c")),
                )?),
                None => None,
            };
            let (marteko_time, expected) = measure(&marteko)?;
            let (rust_time, rust_out) = measure(&rust)?;
            if rust_out != expected {
                return Err(format!(
                    "Rust prints something else than Marteko:\n{rust_out}\nvs\n{expected}"
                ));
            }
            let c_time = match &c {
                Some(c) => {
                    let (t, c_out) = measure(c)?;
                    if c_out != expected {
                        return Err(format!(
                            "C prints something else than Marteko:\n{c_out}\nvs\n{expected}"
                        ));
                    }
                    format!("{:>8.1}ms", ms(t))
                }
                None => format!("{:>10}", "no C"),
            };
            let ratio = ms(marteko_time) / ms(rust_time).max(0.001);
            let verdict = if ratio < 1.15 {
                "as fast".to_string()
            } else {
                format!("{ratio:.1}x slower")
            };
            println!(
                "  {name:<10} {:>8.1}ms {:>8.1}ms {c_time}   {verdict}",
                ms(marteko_time),
                ms(rust_time)
            );
            Ok(())
        })();
        if let Err(e) = result {
            println!("  {name:<10} failed: {e}");
            failed = true;
        }
    }
    println!();
    println!("  The fastest of {RUNS} runs each. All three print exactly the same.");
    if c_compiler.is_none() {
        println!("  No C compiler found (set CC to use one); C was skipped.");
    }
    println!();
    if failed {
        std::process::exit(1);
    }
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Marteko: every `.mko` file in the task folder, compiled to Rust, then by rustc.
fn build_marteko(task: &Path, name: &str, dir: &Path) -> Result<PathBuf, String> {
    let start = task.join(format!("{name}.mko"));
    let mut files = vec![(
        format!("{name}.mko"),
        std::fs::read_to_string(&start).map_err(|e| format!("{}: {e}", start.display()))?,
    )];
    let mut others: Vec<PathBuf> = std::fs::read_dir(task)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "mko") && *p != start)
        .collect();
    others.sort();
    for p in others {
        let file = p.file_name().unwrap().to_string_lossy().to_string();
        files.push((file, std::fs::read_to_string(&p).unwrap()));
    }
    let rust = marteko_lang::compile_files(&files).map_err(|e| {
        let file = e.file.clone().unwrap_or_default();
        let source = files
            .iter()
            .find(|(n, _)| *n == file)
            .map(|(_, s)| s.as_str())
            .unwrap_or("");
        e.render(&file, source)
    })?;
    let source = dir.join("marteko.rs");
    std::fs::write(&source, rust).unwrap();
    build_rust(&source, &dir.join(exe("marteko")))
}

fn build_rust(source: &Path, binary: &Path) -> Result<PathBuf, String> {
    run_compiler(
        Command::new("rustc")
            .args([
                "--edition",
                "2024",
                "-C",
                "opt-level=3",
                "-C",
                "codegen-units=1",
                "-C",
                "panic=abort",
                "-o",
            ])
            .arg(binary)
            .arg(source),
    )?;
    Ok(binary.to_path_buf())
}

fn build_c(cc: &str, source: &Path, binary: &Path) -> Result<PathBuf, String> {
    run_compiler(
        Command::new(cc)
            // Match rustc's opt-level=3 for the Rust and generated Marteko binaries.
            .args(["-O3", "-o"])
            .arg(binary)
            .arg(source)
            .arg("-lm"),
    )?;
    Ok(binary.to_path_buf())
}

fn run_compiler(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).to_string())
    }
}

/// The fastest of RUNS runs, and what the program printed.
fn measure(binary: &Path) -> Result<(Duration, String), String> {
    let mut best = Duration::MAX;
    let mut printed = String::new();
    for _ in 0..RUNS {
        let started = Instant::now();
        let out = Command::new(binary).output().map_err(|e| e.to_string())?;
        let took = started.elapsed();
        if !out.status.success() {
            return Err(format!("{} stopped with an error", binary.display()));
        }
        best = best.min(took);
        printed = String::from_utf8_lossy(&out.stdout).to_string();
    }
    Ok((best, printed))
}

fn find_c_compiler() -> Option<String> {
    let candidates = std::env::var("CC")
        .into_iter()
        .chain(["cc", "gcc", "clang"].map(String::from));
    candidates.into_iter().find(|cc| {
        Command::new(cc)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}
