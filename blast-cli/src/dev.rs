//! `blast dev`: build, serve, and rebuild + reload on every change.

use std::collections::HashMap;
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crate::build::{compile, ensure_wasm_target};
use crate::config::{Config, files_in};
use crate::server::{self, Dev};

pub fn run() -> Result<(), String> {
    let config = Config::load()?;
    ensure_wasm_target();
    let dev = Arc::new(Dev::new(config));
    server::start(Arc::clone(&dev))?;

    let c = &dev.config;
    println!();
    println!("  BLAST dev server");
    println!("    App:      http://localhost:{}", c.port);
    match &c.api_proxy {
        Some(backend) => {
            let up = TcpStream::connect(backend).is_ok();
            println!(
                "    API:      /api -> {backend}{}",
                if up { "" } else { "  (not running yet)" }
            );
        }
        None => println!("    API:      none (set api_proxy in Blast.toml)"),
    }
    if c.start.is_some() {
        println!("    Watching: *.blast, public/   (Ctrl+C stops)");
    } else {
        println!("    Watching: src/, public/, Cargo.toml   (Ctrl+C stops)");
    }
    println!();

    build_and_notify(&dev, false);

    let mut last = snapshot(&dev.config);
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let now = snapshot(&dev.config);
        if now == last {
            continue;
        }
        // Editors often save in several steps: wait until things are quiet.
        std::thread::sleep(Duration::from_millis(150));
        let now = snapshot(&dev.config);
        let code_changed = changed(&last, &now, |p| !p.starts_with(dev.config.public_dir()));
        last = now;
        if code_changed {
            build_and_notify(&dev, true);
        } else {
            println!("  public/ changed, reloading");
            dev.broadcast("reload");
        }
    }
}

fn build_and_notify(dev: &Dev, reload: bool) {
    println!("  Building...");
    let started = Instant::now();
    match compile(&dev.config) {
        Ok(()) => {
            *dev.error.lock().unwrap() = None;
            let size = std::fs::metadata(dev.config.wasm_path())
                .map(|m| m.len())
                .unwrap_or(0);
            println!(
                "  Built in {:.1}s ({:.0} KB). {}",
                started.elapsed().as_secs_f64(),
                size as f64 / 1024.0,
                if reload {
                    "Reloading the browser."
                } else {
                    "Open the app in your browser."
                }
            );
            // Also after the first build: a browser that opened the page while
            // it was still building then shows the app instead of an error.
            dev.broadcast("reload");
        }
        Err(log) => {
            println!("  Build failed. The error is also shown in the browser.");
            *dev.error.lock().unwrap() = Some(log.clone());
            dev.broadcast(&log);
        }
    }
}

type Snapshot = HashMap<PathBuf, SystemTime>;

fn snapshot(config: &Config) -> Snapshot {
    let mut files = files_in(&config.public_dir());
    if config.start.is_some() {
        // A BLAST app: the .blast files in the app folder.
        if let Ok(entries) = std::fs::read_dir(&config.root) {
            files.extend(
                entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "blast")),
            );
        }
    } else {
        files.extend(files_in(&config.root.join("src")));
        files.push(config.root.join("Cargo.toml"));
    }
    files
        .into_iter()
        .filter_map(|f| {
            std::fs::metadata(&f)
                .and_then(|m| m.modified())
                .ok()
                .map(|t| (f, t))
        })
        .collect()
}

fn changed(old: &Snapshot, new: &Snapshot, filter: impl Fn(&PathBuf) -> bool) -> bool {
    new.iter().any(|(p, t)| filter(p) && old.get(p) != Some(t))
        || old.keys().any(|p| filter(p) && !new.contains_key(p))
}
