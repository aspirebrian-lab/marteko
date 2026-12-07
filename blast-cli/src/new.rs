//! `blast new <name>`: creates a new app from the starter template.

use std::path::{Path, PathBuf};

/// Where the BLAST framework lives. Apps depend on it by path, because it is
/// not published on crates.io (yet).
pub fn framework_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("blast-cli is inside the BLAST folder")
        .join("blast")
}

/// `blast new <name>`: a BLAST app. With `rust`: an app written in Rust.
pub fn run(name: &str, rust: bool) -> Result<(), String> {
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && name.starts_with(|c: char| c.is_ascii_lowercase());
    if !valid {
        return Err(format!(
            "`{name}` is not a good app name. Use lowercase letters, digits and dashes, starting with a letter. For example: blast new my-chat"
        ));
    }
    let root = std::env::current_dir()
        .map_err(|e| e.to_string())?
        .join(name);
    if root.exists() {
        return Err(format!(
            "The folder `{name}` exists already. Pick another name."
        ));
    }

    let ident = name.replace('-', "_");
    let framework = framework_path();
    let files: Vec<(&str, String)> = if rust {
        vec![
            ("Cargo.toml", cargo_toml(name, &framework)),
            ("Blast.toml", BLAST_TOML.to_string()),
            ("src/lib.rs", LIB_RS.replace("{name}", name)),
            ("tests/app.rs", TEST_RS.replace("{ident}", &ident)),
            ("public/index.html", INDEX_HTML.replace("{name}", name)),
            ("public/styles.css", STYLES_CSS.to_string()),
            ("README.md", README_MD.replace("{name}", name)),
            (".gitignore", "target/\ndist/\n".to_string()),
        ]
    } else {
        vec![
            ("Blast.toml", BLAST_TOML.to_string()),
            ("app.blast", APP_BLAST.replace("%APP%", name)),
            ("public/index.html", INDEX_HTML.replace("{name}", name)),
            ("public/styles.css", STYLES_CSS.to_string()),
            ("README.md", BLAST_README_MD.replace("{name}", name)),
            (".gitignore", ".blast/\ndist/\napp.local.settings\n".to_string()),
        ]
    };
    for (path, content) in &files {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&full, content)
            .map_err(|e| format!("Cannot write {}: {e}", full.display()))?;
    }

    println!("\n  Created {name}/");
    for (path, _) in &files {
        println!("    {path}");
    }
    println!("\n  Next:");
    println!("    cd {name}");
    println!("    blast dev\n");
    Ok(())
}

fn cargo_toml(name: &str, framework: &Path) -> String {
    format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2024"

[lib]
# cdylib: the WebAssembly file for the browser. rlib: lets tests use the app.
crate-type = ["cdylib", "rlib"]

[dependencies]
blast = {{ path = '{framework}' }}

# This app is its own project, not part of another workspace.
[workspace]

# Small, fast WebAssembly.
[profile.release]
opt-level = 3
lto = true
codegen-units = 1
panic = "abort"
strip = true
"#,
        framework = framework.display()
    )
}

const BLAST_TOML: &str = r#"# Settings for `blast dev` and `blast build`.

# The port of the development server: http://localhost:3000
port = 3000

# Requests to /api/... are passed on to your backend, so the app and the API
# share one address (no CORS trouble). Empty it if you have no backend.
api_proxy = "http://127.0.0.1:8080"
"#;

const APP_BLAST: &str = r#"// %APP%: a BLAST app.
//
// `blast dev` turns this file into an app for the browser, and reloads the
// page every time you save.

page Home

// What the page keeps. Change one, and the screen follows by itself.
Number clicks = 0
Text name = ""

// What is on the screen.
show
    title "%APP%"
    paragraph "Edit app.blast and save. The page reloads by itself."
    row
        button "Click me" with style primary
            when clicked
                set clicks to clicks + 1
        text "Clicked {clicks} times"
    input name with placeholder "Your name"
    if name is not empty
        paragraph "Hello, {name}!"
"#;

const LIB_RS: &str = r#"//! {name}: a BLAST app.
//!
//! `blast dev` builds this file for the browser and reloads the page every
//! time you save.

use blast::prelude::*;
use blast::ui::*;

/// The whole app. Start editing here.
pub fn app() -> View {
    let count = signal(0);

    main_el()
        .class("page")
        .child((
            h1().text("{name}"),
            p().text("Edit src/lib.rs and save. The page reloads by itself."),
            row().child((
                Button::new("Click me")
                    .primary()
                    .on_click(move |_| count.update(|n| *n += 1)),
                span().child(("Clicked ", count, " times")),
            )),
        ))
        .into_view()
}

// Starts `app` in the browser, inside <div id="app"> of public/index.html.
blast::main!(app);
"#;

const TEST_RS: &str = r#"//! Tests run without a browser: `cargo test`.

use blast::testing::mount_test;

#[test]
fn the_button_counts() {
    let app = mount_test({ident}::app);
    app.click("button");
    app.click("button");
    assert!(app.text().contains("Clicked 2 times"));
}
"#;

const INDEX_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
  <title>{name}</title>
  <link rel="stylesheet" href="/blast.css">
  <link rel="stylesheet" href="/styles.css">
  <script src="/blast.js" data-wasm="/app.wasm" defer></script>
</head>
<body>
  <div id="app"></div>
</body>
</html>
"#;

const STYLES_CSS: &str = r#"/* Your styles. BLAST's own styles (blast.css) are in cascade layers,
   so everything here wins without !important. */

.page {
  max-width: 720px;
  margin: 0 auto;
  padding: 64px 24px;
  display: grid;
  gap: 16px;
}

.page h1 {
  font-size: var(--bl-text-3xl);
  font-weight: 800;
}
"#;

const BLAST_README_MD: &str = r#"# {name}

An app written in BLAST.

| Command | What it does |
| --- | --- |
| `blast dev` | Build, serve on http://localhost:3000, reload on every save |
| `blast build` | Build an optimised version into `dist/` |

- `app.blast`: your page. Other `.blast` files in this folder (types, classes, functions) are part of the app too.
- `public/`: `index.html`, `styles.css`, images and other files, served as they are
- `Blast.toml`: the port, and where `/api` requests go
- `.blast/`: the Rust code BLAST makes from your files. Do not edit it.
"#;

const README_MD: &str = r#"# {name}

An app built with BLAST.

| Command | What it does |
| --- | --- |
| `blast dev` | Build, serve on http://localhost:3000, reload on every save |
| `blast build` | Build an optimised version into `dist/` |
| `cargo test` | Run the tests, without a browser |

- `src/lib.rs`: your app
- `public/`: `index.html`, `styles.css`, images and other files, served as they are
- `Blast.toml`: the port, and where `/api` requests go
"#;
