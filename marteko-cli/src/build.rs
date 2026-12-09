//! Compiling the app to WebAssembly, and `marteko build`.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use crate::config::{Config, files_in};

const AZURE_CONFIG: &str = r#"{
  "trailingSlash": "never",
{404}{routes}  "mimeTypes": { ".wasm": "application/wasm" },
  "globalHeaders": {
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "strict-origin-when-cross-origin",
    "Content-Security-Policy": "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' https://fonts.googleapis.com; font-src https://fonts.gstatic.com; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"
  }
}
"#;

/// Public files are already in dist; an app's own Azure settings take precedence.
fn azure_config(dist: &Path) -> std::io::Result<()> {
    let path = dist.join("staticwebapp.config.json");
    if path.try_exists()? {
        return Ok(());
    }
    let rewrite = if dist.join("404.html").is_file() {
        "  \"responseOverrides\": { \"404\": { \"rewrite\": \"/404.html\" } },\n"
    } else {
        ""
    };
    let routes = if dist.join("__marteko_route.html").is_file() {
        r#"  "navigationFallback": { "rewrite": "/__marteko_route.html", "exclude": ["/api", "/api/*", "/.auth", "/.auth/*", "/*.{css,js,mjs,wasm,json,xml,txt,png,jpg,jpeg,webp,svg,gif,ico,woff,woff2,ttf,otf,webmanifest}"] },
"#
    } else {
        ""
    };
    std::fs::write(path, AZURE_CONFIG.replace("{404}", rewrite).replace("{routes}", routes))
}

/// Makes sure Rust can compile for the browser. Quick when it already can.
pub fn ensure_wasm_target() {
    let installed = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("wasm32-unknown-unknown"))
        .unwrap_or(true); // no rustup: let cargo report the problem
    if !installed {
        println!("  Installing the WebAssembly target (once per computer)...");
        let _ = Command::new("rustup")
            .args(["target", "add", "wasm32-unknown-unknown"])
            .status();
    }
}

/// Builds the app. On failure, returns the compiler's messages (without
/// terminal colours) so `marteko dev` can show them in the browser too.
pub fn compile(config: &Config, dev: bool) -> Result<(), String> {
    if config.start.is_some() {
        crate::lang::generate_app(config).inspect_err(|e| eprintln!("\n{e}"))?;
    }
    let mut child = Command::new("cargo")
        .env("MARTEKO_DEV_RELOAD", if dev { "1" } else { "0" })
        .args([
            "build",
            "--lib",
            "--release",
            "--target",
            "wasm32-unknown-unknown",
            "--color",
            "always",
        ])
        .current_dir(&config.crate_dir)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Cannot run cargo: {e}"))?;

    // Show cargo's output as it comes, and keep a copy.
    let mut log = String::new();
    if let Some(stderr) = child.stderr.take() {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            eprintln!("{line}");
            log.push_str(&strip_ansi(&line));
            log.push('\n');
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        // Keep the interesting part: from the first error on.
        let start = log.find("error").unwrap_or(0);
        Err(log[start..].trim().to_string())
    }
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // Skip "ESC [ ... letter".
            for d in chars.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `marteko build`: an optimised app in `dist/`, ready to put on a web server.
pub fn run() -> Result<(), String> {
    let config = Config::load()?;
    ensure_wasm_target();
    println!("\n  Building {} for production...\n", config.lib_name);
    compile(&config, false).map_err(|_| "The build failed. See the messages above.".to_string())?;

    let dist = config.root.join("dist");
    let _ = std::fs::remove_dir_all(&dist);
    std::fs::create_dir_all(&dist).map_err(|e| e.to_string())?;
    let public = config.public_dir();
    for file in files_in(&public) {
        let target = dist.join(file.strip_prefix(&public).unwrap());
        std::fs::create_dir_all(target.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::copy(&file, &target).map_err(|e| e.to_string())?;
    }
    std::fs::write(dist.join("marteko.js"), marteko::assets::JS).map_err(|e| e.to_string())?;
    std::fs::write(dist.join("marteko.css"), marteko::assets::CSS).map_err(|e| e.to_string())?;
    std::fs::copy(config.wasm_path(), dist.join("app.wasm")).map_err(|e| e.to_string())?;
    if config.start.is_some() {
        println!("\n  Writing the HTML of every page...");
        let status = Command::new("cargo")
            .args(["run", "--quiet", "--bin", "pages", "--"])
            .arg(&dist)
            .current_dir(&config.crate_dir)
            .status()
            .map_err(|e| format!("Cannot run cargo: {e}"))?;
        if !status.success() {
            return Err("The pages could not be written. See the messages above.".into());
        }
    }

    azure_config(&dist).map_err(|e| format!("Cannot write staticwebapp.config.json: {e}"))?;

    println!("\n  Done. dist/ contains:");
    for file in files_in(&dist) {
        let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
        println!(
            "    {:<32} {:>8.1} KB",
            file.strip_prefix(&dist).unwrap().display(),
            size as f64 / 1024.0
        );
    }
    println!("\n  Serve this folder with any web server. Send /api to your backend.\n");
    std::io::stdout().flush().ok();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn azure_config_adds_a_404_rewrite_only_when_the_page_exists_and_keeps_custom_settings() {
        let dist = std::env::temp_dir().join(format!("marteko-azure-config-{}", std::process::id()));
        std::fs::create_dir(&dist).unwrap();
        let path = dist.join("staticwebapp.config.json");

        azure_config(&dist).unwrap();
        let defaults = std::fs::read_to_string(&path).unwrap();
        assert!(defaults.contains(r#"".wasm": "application/wasm""#));
        assert!(defaults.contains("Content-Security-Policy"));
        assert!(!defaults.contains("responseOverrides"));
        assert!(!defaults.contains("navigationFallback"));

        std::fs::remove_file(&path).unwrap();
        std::fs::write(dist.join("404.html"), "<h1>Page not found</h1>").unwrap();
        azure_config(&dist).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains(r#""rewrite": "/404.html""#));

        std::fs::remove_file(&path).unwrap();
        let shell = dist.join("__marteko_route.html");
        std::fs::write(&shell, "<div id=\"app\"></div>").unwrap();
        azure_config(&dist).unwrap();
        let generated = std::fs::read_to_string(&path).unwrap();
        assert!(generated.contains(r#""navigationFallback": { "rewrite": "/__marteko_route.html""#));
        assert!(generated.contains(r#""/api/*""#));

        let custom = r#"{ "trailingSlash": "always" }"#;
        std::fs::write(&path, custom).unwrap();
        azure_config(&dist).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), custom);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(dist.join("404.html")).unwrap();
        std::fs::remove_file(shell).unwrap();
        std::fs::remove_dir(&dist).unwrap();
    }

    #[test]
    fn strips_colours() {
        assert_eq!(
            super::strip_ansi("\u{1b}[1m\u{1b}[31merror\u{1b}[0m: oops"),
            "error: oops"
        );
    }
}
