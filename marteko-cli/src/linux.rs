//! Builds a program for Linux, on any computer. Rust does its own part. Some parts are
//! written in C (the database, HTTPS): Zig compiles those, and is fetched once.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use crate::image::sha256;

const ZIG: &str = "0.17.1";
/// For every computer to build on: the hash of its Zig, from ziglang.org.
const ZIGS: [(&str, &str, &str); 6] = [
    ("x86_64", "windows", "b03f477a1943673e02aca0f570e8030dffd536ce1f45cbc4d3326ec31159562e"),
    ("aarch64", "windows", "4789895bdb1e312a2ea73b2a7c0a0cc8d2ab62ba6976e834a7c54cf443377c15"),
    ("x86_64", "linux", "3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a"),
    ("aarch64", "linux", "a1546d5646eb184437918d6635ca6b762a0e889eac09cef720ee7a1ed3fe7795"),
    ("x86_64", "macos", "9af07b20319fbd0c92ee46ad23e81d6a782b1aaea2cfb8dcbff35f1d2c7ddbb7"),
    ("aarch64", "macos", "75f1bc7a1e9852f17ec9a0c1895f767c4ec56d46bc8a834920eece1d0359dd8d"),
];
/// Where the tools below find Zig.
const ZIG_PATH: &str = "MARTEKO_ZIG";

/// A kind of computer to build for.
#[derive(Clone, Copy)]
pub struct Processor {
    /// As in an image.
    pub name: &'static str,
    rust: &'static str,
    zig: &'static str,
}

pub const X64: Processor =
    Processor { name: "amd64", rust: "x86_64-unknown-linux-musl", zig: "x86_64-linux-musl" };
pub const ARM: Processor =
    Processor { name: "arm64", rust: "aarch64-unknown-linux-musl", zig: "aarch64-linux-musl" };

/// Builds the Rust project in `project`, and gives the place of the program.
pub fn build(project: &Path, name: &str, profile: &str, target: &Path, to: Processor) -> Result<PathBuf, String> {
    add_rust(to)?;
    let home = home()?;
    let zig = match std::env::var_os(ZIG_PATH) {
        Some(own) => PathBuf::from(own),
        None => fetch_zig(&home)?,
    };
    let tool = |name: &str| copy_of_me(&home, name);
    let for_cargo = to.rust.to_uppercase().replace('-', "_");
    let for_c = to.rust.replace('-', "_");
    println!("  Building for Linux. The first time takes a few minutes...");
    let status = Command::new("cargo")
        .args(["build", "--profile", profile, "--quiet", "--target", to.rust, "--manifest-path"])
        .arg(project.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", target)
        // It comes with Rust. The linker of this computer only knows its own system.
        .env(format!("CARGO_TARGET_{for_cargo}_LINKER"), "rust-lld")
        .env(format!("CC_{for_c}"), tool("marteko-cc")?)
        .env(format!("AR_{for_c}"), tool("marteko-ar")?)
        .env(ZIG_PATH, zig)
        .env("ZIG_GLOBAL_CACHE_DIR", home.join("zig-cache"))
        .status()
        .map_err(|e| format!("Cannot run cargo: {e}"))?;
    if !status.success() {
        return Err("The program could not be built for Linux. If Rust reported a problem in main.rs, that is a bug in Marteko itself: please share it.".into());
    }
    Ok(target.join(to.rust).join(profile).join(name))
}

/// Rust needs its own library for the other system, once.
fn add_rust(to: Processor) -> Result<(), String> {
    let Ok(have) = Command::new("rustup").args(["target", "list", "--installed"]).output() else {
        return Ok(()); // Rust came another way. Cargo says it when something is missing.
    };
    if String::from_utf8_lossy(&have.stdout).lines().any(|l| l.trim() == to.rust) {
        return Ok(());
    }
    println!("  Getting Rust for Linux (once)...");
    let status = Command::new("rustup").args(["target", "add", to.rust]).stderr(Stdio::null()).status();
    if status.is_ok_and(|s| s.success()) {
        Ok(())
    } else {
        Err(format!("Cannot get Rust for Linux. Is there internet? Try: rustup target add {}", to.rust))
    }
}

/// The folder for what is fetched once.
fn home() -> Result<PathBuf, String> {
    let from = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let cache = if cfg!(windows) {
        from("LOCALAPPDATA")
    } else {
        from("XDG_CACHE_HOME").or_else(|| from("HOME").map(|h| h.join(".cache")))
    };
    let dir = cache.ok_or("There is no folder for what Marteko needs to keep")?.join("marteko");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot make {}: {e}", dir.display()))?;
    Ok(dir)
}

fn fetch_zig(home: &Path) -> Result<PathBuf, String> {
    use std::env::consts::{ARCH, EXE_SUFFIX, OS};
    let name = format!("zig-{ARCH}-{OS}-{ZIG}");
    let program = home.join(&name).join(format!("zig{EXE_SUFFIX}"));
    if program.exists() {
        return Ok(program);
    }
    let (.., hash) = ZIGS.iter().find(|(arch, os, _)| (*arch, *os) == (ARCH, OS)).ok_or_else(|| {
        format!("There is no Zig for this computer ({ARCH}, {OS}). Install it yourself, and set {ZIG_PATH} to its place.")
    })?;
    let file = format!("{name}.{}", if cfg!(windows) { "zip" } else { "tar.xz" });
    println!("  Getting the C compiler Zig {ZIG} from ziglang.org (once, at most 100 MB)...");
    // First elsewhere: a download that stops halfway is not used.
    let new = home.join(format!("new-{}", std::process::id()));
    let result = unpack(&new, &file, hash).and_then(|()| {
        std::fs::rename(new.join(&name), home.join(&name))
            .or_else(|e| if program.exists() { Ok(()) } else { Err(e) })
            .map_err(|e| format!("Cannot keep Zig in {}: {e}", home.display()))
    });
    let _ = std::fs::remove_dir_all(&new);
    result.map(|()| program)
}

fn unpack(dir: &Path, file: &str, hash: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Cannot make {}: {e}", dir.display()))?;
    let packed = dir.join(file);
    let got = Command::new("curl")
        .args(["-q", "-fsSL", "--proto", "=https", "--retry", "3", "-o"])
        .arg(&packed)
        .arg(format!("https://ziglang.org/download/{ZIG}/{file}"))
        .status();
    if !got.is_ok_and(|s| s.success()) {
        return Err("Cannot get Zig from ziglang.org. Is there internet?".into());
    }
    let bytes = std::fs::read(&packed).map_err(|e| e.to_string())?;
    if sha256(&bytes) != hash {
        return Err("What came from ziglang.org is not the Zig that Marteko knows, so it is not used. Try again later.".into());
    }
    // The `tar` of Git for Windows cannot read a zip. The one of Windows can.
    let tar = match std::env::var_os("SystemRoot") {
        Some(root) if cfg!(windows) => Path::new(&root).join("System32").join("tar.exe"),
        _ => PathBuf::from("tar"),
    };
    let done = Command::new(tar).arg("-xf").arg(&packed).arg("-C").arg(dir).status();
    if done.is_ok_and(|s| s.success()) { Ok(()) } else { Err("Cannot unpack Zig.".into()) }
}

/// Cargo wants the C compiler to be one program, so `marteko` plays it under another
/// name: see [`play`].
fn copy_of_me(home: &Path, name: &str) -> Result<PathBuf, String> {
    let copy = home.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let bytes = std::fs::read(me).map_err(|e| e.to_string())?;
    if std::fs::read(&copy).is_ok_and(|old| old == bytes) {
        return Ok(copy);
    }
    let problem = |e: std::io::Error| format!("Cannot write {}: {e}", copy.display());
    std::fs::write(&copy, bytes).map_err(problem)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o755)).map_err(problem)?;
    }
    Ok(copy)
}

/// When this is `marteko-cc` or `marteko-ar`: lets Zig do the work.
pub fn play() -> Option<ExitCode> {
    let mut args = std::env::args_os();
    let name = PathBuf::from(args.next()?);
    let tool = match name.file_stem()?.to_str()? {
        "marteko-cc" => "cc",
        "marteko-ar" => "ar",
        _ => return None,
    };
    let mut zig = Command::new(std::env::var_os(ZIG_PATH)?);
    zig.arg(tool).args(args.map(|a| match a.to_str() {
        Some(text) => for_zig(text).into(),
        None => a,
    }));
    if tool == "cc" {
        // Zig adds checks that need a library of its own.
        zig.arg("-fno-sanitize=undefined");
    }
    Some(match zig.status() {
        Ok(status) => ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1)),
        Err(e) => {
            eprintln!("Cannot run Zig: {e}");
            ExitCode::FAILURE
        }
    })
}

/// Zig has other names for the systems than Rust.
fn for_zig(arg: &str) -> String {
    [X64, ARM].iter().fold(arg.to_string(), |arg, p| {
        if arg == format!("--target={}", p.rust) { format!("--target={}", p.zig) } else { arg }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_for_zig() {
        assert_eq!(for_zig("--target=x86_64-unknown-linux-musl"), "--target=x86_64-linux-musl");
        assert_eq!(for_zig("--target=aarch64-unknown-linux-musl"), "--target=aarch64-linux-musl");
        assert_eq!(for_zig("-O3"), "-O3");
    }
}
