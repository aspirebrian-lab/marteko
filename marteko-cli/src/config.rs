//! Reading the app folder: `Marteko.toml` and the package name in `Cargo.toml`.

use std::path::{Path, PathBuf};

/// A Cargo manifest path as a TOML basic string, including the quotes.
pub fn cargo_path(path: &Path) -> Result<String, String> {
    let path = path.to_str().ok_or_else(|| format!("Cargo needs a Unicode path: {}", path.display()))?;
    Ok(marteko::json::Json::from(path).to_string())
}

pub struct Config {
    /// The app folder.
    pub root: PathBuf,
    /// Where cargo builds: the app folder for a Rust app, `.marteko/app` for a
    /// Marteko app (the Rust that Marteko makes from the `.mko` files).
    pub crate_dir: PathBuf,
    /// The page file of a Marteko app, like `app.mko`. `None` for a Rust app.
    pub start: Option<PathBuf>,
    /// The library name, as it appears in the `.wasm` file name.
    pub lib_name: String,
    pub port: u16,
    /// Where `/api/...` requests go, like `127.0.0.1:8080`. `None`: no backend.
    pub api_proxy: Option<String>,
}

impl Config {
    /// Finds the app folder (the current one or a parent with `Marteko.toml`).
    pub fn load() -> Result<Config, String> {
        let mut dir = std::env::current_dir().map_err(|e| e.to_string())?;
        loop {
            if dir.join("Marteko.toml").exists() {
                break;
            }
            if !dir.pop() {
                return Err("No Marteko.toml found. Run this inside an app folder, or create one with `marteko new my-app`.".into());
            }
        }
        let settings =
            std::fs::read_to_string(dir.join("Marteko.toml")).map_err(|e| e.to_string())?;
        // A Rust app has a Cargo.toml; a Marteko app has .mko files.
        let (name, crate_dir, start) = if dir.join("Cargo.toml").exists() {
            let cargo =
                std::fs::read_to_string(dir.join("Cargo.toml")).map_err(|e| e.to_string())?;
            let name = value(&cargo, "name").ok_or("Cargo.toml has no package name")?;
            (name, dir.clone(), None)
        } else {
            let start = crate::lang::app_start(&dir, &|p| std::fs::read_to_string(p));
            let folder = dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("app")
                .to_string();
            (
                crate_name(&folder),
                dir.join(".marteko").join("app"),
                Some(start.unwrap_or_else(|| dir.join("app.mko"))),
            )
        };
        let port = match value(&settings, "port") {
            Some(p) => p
                .parse()
                .map_err(|_| format!("Marteko.toml: `port = {p}` is not a port number"))?,
            None => 3000,
        };
        let api_proxy = value(&settings, "api_proxy")
            .filter(|v| !v.is_empty())
            .map(|v| {
                v.trim_start_matches("http://")
                    .trim_end_matches('/')
                    .to_string()
            });
        Ok(Config {
            root: dir,
            crate_dir,
            start,
            lib_name: name.replace('-', "_"),
            port,
            api_proxy,
        })
    }

    pub fn wasm_path(&self) -> PathBuf {
        self.crate_dir
            .join("target")
            .join("wasm32-unknown-unknown")
            .join("release")
            .join(format!("{}.wasm", self.lib_name))
    }

    pub fn public_dir(&self) -> PathBuf {
        self.root.join("public")
    }
}

/// A name cargo accepts: lowercase letters, digits and dashes.
pub fn crate_name(folder: &str) -> String {
    let name: String = folder
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    if name.starts_with(|c: char| c.is_ascii_lowercase()) {
        name
    } else {
        format!("app-{name}")
    }
}

/// The value of the first `key = value` line. Good enough for our two small
/// files; a real tool would use the `toml` crate.
pub fn value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.split('#').next()?.trim();
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches(['"', '\'']).to_string())
    })
}

/// Every file under `dir`, recursively.
pub fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::value;

    #[test]
    fn reads_values() {
        let text = "[package]\nname = \"my-app\" # the name\nport = 4000\napi_proxy = 'http://127.0.0.1:8080/'";
        assert_eq!(value(text, "name").as_deref(), Some("my-app"));
        assert_eq!(value(text, "port").as_deref(), Some("4000"));
        assert_eq!(value(text, "missing"), None);
    }
}
