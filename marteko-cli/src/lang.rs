//! `marteko run`, `marteko test`, `marteko check` and `marteko rust`: the Marteko language.

use std::path::Path;
use std::process::Command;

/// The folder of the app that `file` belongs to: the one with `Marteko.toml`.
fn app_folder(file: &Path) -> Option<&Path> {
    file.ancestors().skip(1).find(|dir| dir.join("Marteko.toml").is_file())
}

/// The folder of the program or app that starts with this file.
pub fn program_folder(start: &Path) -> &Path {
    match app_folder(start) {
        Some(dir) if dir.as_os_str().is_empty() => Path::new("."),
        Some(dir) => dir,
        None => folder_of(start),
    }
}

/// The `.mko` and `.settings` files of a program. An app can have them in folders too.
pub fn program_files(folder: &Path) -> std::io::Result<Vec<std::path::PathBuf>> {
    let app = folder.join("Marteko.toml").is_file();
    let mut out = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(dir) = folders.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or(".");
            if path.is_dir() {
                let other = name.starts_with('.') || dir == folder && matches!(name, "public" | "dist" | "target");
                // Another app in this folder is not a part of it.
                if app && !other && !path.join("Marteko.toml").exists() {
                    folders.push(path);
                }
            } else if path.extension().is_some_and(|x| x == "mko" || x == "settings") {
                out.push(path);
            }
        }
    }
    out.sort_by_key(|p| (is_settings(p), p.clone()));
    Ok(out)
}

/// What a file of a program is called: `home.mko`, or `pages/home.mko`.
pub fn name_in(folder: &Path, file: &Path) -> String {
    let name = file.strip_prefix(folder).unwrap_or(file);
    name.to_string_lossy().replace('\\', "/")
}

/// Where the app in `folder` starts: what `Marteko.toml` says, `app.mko`, or the page at `/`.
pub fn app_start(folder: &Path, text: Reader) -> Option<std::path::PathBuf> {
    let settings = std::fs::read_to_string(folder.join("Marteko.toml")).unwrap_or_default();
    if let Some(start) = crate::config::value(&settings, "start") {
        return Some(folder.join(start));
    }
    let app = folder.join("app.mko");
    if app.exists() {
        return Some(app);
    }
    let first = |file: &std::path::PathBuf| {
        let text = text(file).ok()?;
        let page = text.lines().find(|l| l.starts_with("page "))?;
        Some(!page.contains(" at ") || page.contains(" at \"/\""))
    };
    program_files(folder).ok()?.into_iter().find(|f| first(f) == Some(true))
}

/// Reads the start file and every other `.mko` file in its folder
/// (classes often live in their own file): `(file name, text)`, start first.
/// The settings (`app.settings`) come last.
pub fn read_files(start: &Path) -> Result<Vec<(String, String)>, String> {
    read_files_with(start, &|p| std::fs::read_to_string(p))
}

/// Reads the text of a file: from disk, or what an editor has not saved yet.
pub type Reader<'a> = &'a dyn Fn(&Path) -> std::io::Result<String>;

/// [`read_files`], with another way to read a file.
pub fn read_files_with(start: &Path, text: Reader) -> Result<Vec<(String, String)>, String> {
    let dir = program_folder(start);
    let name = |p: &Path| name_in(dir, p);
    let read =
        |p: &Path| text(p).map_err(|e| format!("Cannot read {}: {e}", p.display()));
    let mut files = vec![(name(start), read(start)?)];
    let others = program_files(dir).map_err(|e| format!("Cannot read the folder {}: {e}", dir.display()))?;
    for other in &others {
        if name(other) == files[0].0 {
            continue;
        }
        files.push((name(other), read(other)?));
    }
    Ok(files)
}

fn is_settings(path: &Path) -> bool {
    path.extension().is_some_and(|x| x == "settings")
}

/// A compiler error as the user sees it: the line, a marker and a suggestion.
pub fn render(e: &marteko_lang::Error, files: &[(String, String)]) -> String {
    let file = e.file.clone().unwrap_or_else(|| files[0].0.clone());
    let source = files
        .iter()
        .find(|(n, _)| *n == file)
        .map(|(_, s)| s.as_str())
        .unwrap_or("");
    e.render(&file, source)
}

/// Reads and compiles a program. On an error, prints it nicely.
fn compile(path: &str) -> Result<marteko_lang::compiler::Compiled, String> {
    if !path.ends_with(".mko") {
        return Err(format!("`{path}` is not a .mko file"));
    }
    let path = Path::new(path);
    let folder = program_folder(path);
    let start = if folder.join("architecture.mko").is_file() {
        app_start(folder, &|p| std::fs::read_to_string(p))
            .ok_or_else(|| "Set start in Marteko.toml for this architecture.".to_string())?
    } else {
        path.to_path_buf()
    };
    let files = read_files(&start)?;
    marteko_lang::compile_app(&files).map_err(|e| show(&e, &files))
}

/// Prints an error nicely, and gives the last line.
fn show(e: &marteko_lang::Error, files: &[(String, String)]) -> String {
    eprintln!();
    eprint!("{}", render(e, files));
    "The program was not run. Fix the line above and try again.".to_string()
}

/// `marteko check hello.mko`: only the checks.
pub fn check(path: &str) -> Result<(), String> {
    compile(path)?;
    println!("  {path}: no problems found.");
    Ok(())
}

/// `marteko check --json file.mko`: the checks for an editor. Prints one line
/// of JSON: `{"ok":true}`, or the error with its file, place, message and help.
/// `file` can be any `.mko` file of a program or app: the start file is
/// found by itself, so a class file is checked together with its program.
pub fn check_json(path: &str) {
    let start = start_file(Path::new(path), &|p| std::fs::read_to_string(p));
    let result = read_files(&start).and_then(|files| {
        marteko_lang::compile_app(&files)
            .map(|_| ())
            .map_err(|e| {
                let file = e.file.clone().unwrap_or_else(|| files[0].0.clone());
                format!(
                    "{{\"ok\":false,\"file\":{},\"line\":{},\"col\":{},\"len\":{},\"message\":{},\"help\":{}}}",
                    json_text(&file),
                    e.line,
                    e.col,
                    e.len,
                    json_text(&e.message),
                    e.help.as_deref().map(json_text).unwrap_or_else(|| "null".into())
                )
            })
    });
    match result {
        Ok(()) => println!("{{\"ok\":true}}"),
        Err(json) if json.starts_with('{') => println!("{json}"),
        Err(message) => println!(
            "{{\"ok\":false,\"file\":null,\"line\":1,\"col\":1,\"len\":1,\"message\":{},\"help\":null}}",
            json_text(&message)
        ),
    }
}

/// The start file of the program or app that `file` belongs to: the page where an app
/// starts, else the file with code outside a function.
pub fn start_file(file: &Path, text: Reader) -> std::path::PathBuf {
    let dir = file
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if let Some(start) = app_folder(file).and_then(|app| app_start(app, text)).filter(|s| s.exists()) {
        return start;
    }
    let loose = |p: &Path| {
        text(p).is_ok_and(|text| {
            text.lines().any(|line| {
                let first = line.split_whitespace().next().unwrap_or("");
                !line.starts_with([' ', '\t'])
                    && !first.is_empty()
                    && !first.starts_with("//")
                    && ![
                        "type", "choice", "class", "function", "input:", "keep:", "returns:",
                        "can", "page", "show", "listen", "contract", "uses:", "acts", "answer",
                        "sends:", "action", "event", "when", "before", "after", "test",
                        "database", "every", "at", "needs:", "api", "address:", "header:",
                        "wait",
                    ]
                    .contains(&first)
            })
        })
    };
    if !is_settings(file) && loose(file) {
        return file.to_path_buf();
    }
    let mut all: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "mko") && p.is_file())
        .collect();
    all.sort();
    if let Some(start) = all.iter().find(|p| loose(p)) {
        return start.clone();
    }
    // Settings are never the start themselves.
    let first = all.into_iter().next().filter(|_| is_settings(file));
    first.unwrap_or_else(|| file.to_path_buf())
}

/// A text as a JSON string.
fn json_text(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `marteko rust hello.mko`: shows the Rust code Marteko makes.
pub fn rust(path: &str) -> Result<(), String> {
    print!("{}", compile(path)?.rust);
    Ok(())
}

/// What a program on your own computer gets from `app.settings` and
/// `app.local.settings`, through its environment. What is there already stays.
fn home_settings(compiled: &marteko_lang::compiler::Compiled) -> Vec<(String, String)> {
    let set = |name: &str| {
        let mut names = std::env::vars_os().map(|(n, _)| n);
        names.any(|n| n.to_str().is_some_and(|n| n.eq_ignore_ascii_case(name)))
    };
    let mut out = Vec::new();
    if let Some(home) = &compiled.environment {
        let chosen = std::env::var("MARTEKO_ENV").unwrap_or_default();
        if chosen.trim().is_empty() {
            out.push(("MARTEKO_ENV".to_string(), home.clone()));
        } else if !chosen.trim().eq_ignore_ascii_case(home) {
            return out; // these values are for your own computer only
        }
    }
    out.extend(compiled.local_settings.iter().filter(|(name, _)| !set(name)).cloned());
    out
}

/// The secrets in `app.local.settings` must not end up in git.
fn warn_about_git(dir: &Path) {
    let file = marteko_lang::parser::LOCAL_FILE;
    if !dir.join(file).exists() {
        return;
    }
    // 0: git skips it. 1: it does not. Anything else: there is no git here.
    let git = Command::new("git").arg("-C").arg(dir).args(["check-ignore", "-q", file]).output();
    if git.is_ok_and(|out| out.status.code() == Some(1)) {
        eprintln!("warning: git does not skip {file}, and your secrets are in it. Add a line to .gitignore: {file}\n");
    }
}

/// `marteko run hello.mko`: check, turn into Rust, build and run.
pub fn run(path: &str) -> Result<(), String> {
    let compiled = compile(path)?;
    if compiled.page {
        return Err(format!(
            "{path} is a page, for the browser. Run `marteko dev` in its folder instead."
        ));
    }
    let status = build_and_run(Path::new(path), "", &compiled, &[])?;
    if !status.success() {
        return Err("The program stopped with an error. If Rust reported a problem in main.rs, that is a bug in Marteko itself: please share it.".into());
    }
    Ok(())
}

/// The start file of the program at `path`: a folder, or a file in it.
pub fn find_start(path: &Path) -> Result<std::path::PathBuf, String> {
    let file = if path.is_dir() {
        let entries = std::fs::read_dir(path).map_err(|e| e.to_string())?;
        let mut files: Vec<_> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        files.retain(|p| p.extension().is_some_and(|x| x == "mko") && p.is_file());
        files.sort();
        files.into_iter().next().ok_or_else(|| {
            format!("There is no .mko file in {}. Go to the folder of your program, or name it", path.display())
        })?
    } else {
        path.to_path_buf()
    };
    Ok(start_file(&file, &|p| std::fs::read_to_string(p)))
}

/// What comes after the name of the program that looks at its own data.
const DATA: &str = "-data";

/// The page of `marteko data` reads the Marteko language, so it needs more than a server.
fn with_screen(mut compiled: marteko_lang::compiler::Compiled) -> marteko_lang::compiler::Compiled {
    compiled.rust = compiled.rust.replacen("    ::marteko_server::tool(", "    ::martekodb::tool(", 1);
    compiled
}

/// `marteko backup to shop.backup`: the program in this folder does it itself. It has another
/// name than in `marteko run`, because that one can run now.
pub fn tool(words: &[String]) -> Result<(), String> {
    let start = find_start(Path::new("."))?;
    let files = read_files(&start)?;
    let compiled = marteko_lang::compile_app(&files).map_err(|e| show(&e, &files))?;
    if !compiled.database {
        return Err("The program in this folder has no database".into());
    }
    let compiled = with_screen(compiled);
    match build_and_run(&start, DATA, &compiled, words)?.success() {
        true => Ok(()),
        // It said itself what is wrong.
        false => std::process::exit(1),
    }
}

/// `marteko test`: runs every test in a folder. `path` is the folder, or a file
/// in it.
pub fn test(path: &str) -> Result<(), String> {
    let start = find_start(Path::new(path))?;
    let files = read_files(&start)?;
    let Some(compiled) = marteko_lang::compile_tests(&files).map_err(|e| show(&e, &files))? else {
        println!("  There are no tests yet. A test looks like this, in any file:\n");
        println!("test \"one and one\"\n    act\n        Number sum = 1 + 1\n    assert\n        sum is 2");
        return Ok(());
    };
    let status = build_and_run(&start, "-test", &compiled, &[])?;
    match status.code() {
        Some(0) => Ok(()),
        // The tests said themselves what is wrong.
        Some(3) => std::process::exit(1),
        _ => Err("The tests did not run. If Rust reported a problem in main.rs, that is a bug in Marteko itself: please share it.".into()),
    }
}

/// The Rust project that a program became.
pub struct Project {
    pub dir: std::path::PathBuf,
    /// The name of its program.
    pub name: String,
    /// Where Cargo builds it.
    pub target: std::path::PathBuf,
}

pub fn folder_of(file: &Path) -> &Path {
    file.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

/// Makes the Rust project of a program.
pub fn make_project(
    file: &Path,
    suffix: &str,
    compiled: &marteko_lang::compiler::Compiled,
) -> Result<Project, String> {
    let dir = folder_of(file);
    let stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("program");
    let stem = &format!("{stem}{suffix}");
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
    let project = dir.join(".marteko").join(stem);
    std::fs::create_dir_all(project.join("src")).map_err(|e| e.to_string())?;
    let mut manifest = format!(
        "[package]\nname = \"marteko-{crate_name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n"
    );
    if compiled.server || compiled.page {
        let framework = crate::new::framework_path()?;
        let server = framework.with_file_name("marteko-server");
        let server = if compiled.server {
            // An image can go anywhere. At home, only who asks for it has to wait for it.
            let telemetry = suffix == "-publish" || std::env::var_os("OTEL_EXPORTER_OTLP_ENDPOINT").is_some();
            let features = [
                ("database", compiled.database),
                ("postgres", compiled.postgres),
                ("sqlserver", compiled.sqlserver),
                ("mongodb", compiled.mongodb),
                ("own", compiled.own),
                ("own-azure", compiled.own_azure),
                ("own-far", compiled.own_far),
                ("secrets", compiled.secrets),
                ("outside", compiled.outside),
                ("telemetry", telemetry),
                ("server-tls", compiled.server_tls),
            ];
            let features: Vec<&str> = features.iter().filter(|(_, on)| *on).map(|(f, _)| *f).collect();
            let screen = if suffix == DATA {
                format!("martekodb = {{ path = {}, default-features = false, features = [\"screen\"] }}\n", crate::config::cargo_path(&framework.with_file_name("martekodb"))?)
            } else {
                String::new()
            };
            format!("marteko-server = {{ path = {}, features = {features:?} }}\n{screen}", crate::config::cargo_path(&server)?)
        } else {
            String::new()
        };
        // The parts that never change are made fast once.
        manifest.push_str(&format!(
            "\n[dependencies]\nmarteko = {{ path = {} }}\n{server}\n[profile.dev.package.\"*\"]\nopt-level = 3\n",
            crate::config::cargo_path(&framework)?
        ));
    }
    // `marteko publish` makes it as fast as it can be. A number that does not fit still stops
    // an answer, as in `marteko run`: it must not go on with a wrong one.
    manifest.push_str(
        "\n[profile.release]\nopt-level = 3\nlto = true\ncodegen-units = 1\nstrip = true\noverflow-checks = true\n\n[profile.release.package.\"*\"]\noverflow-checks = false\n",
    );
    write_if_changed(&project.join("Cargo.toml"), &manifest)?;
    write_if_changed(&project.join("src").join("main.rs"), &compiled.rust)?;
    Ok(Project {
        dir: project,
        name: format!("marteko-{crate_name}"),
        target: dir.join(".marteko").join("target"),
    })
}

/// Makes the Rust project of a program, and runs it.
fn build_and_run(
    file: &Path,
    suffix: &str,
    compiled: &marteko_lang::compiler::Compiled,
    words: &[String],
) -> Result<std::process::ExitStatus, String> {
    let project = make_project(file, suffix, compiled)?;
    let dir = folder_of(file);
    warn_about_git(dir);
    // A database is kept next to the .mko files, wherever this is started from.
    let data = std::env::var_os("MARTEKO_DATA").unwrap_or_else(|| {
        std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf()).into_os_string()
    });
    Command::new("cargo")
        .args(["run", "--quiet", "--manifest-path"])
        .env("MARTEKO_DATA", data)
        .envs(home_settings(compiled))
        .arg(project.dir.join("Cargo.toml"))
        .arg("--")
        .args(words)
        .env("CARGO_TARGET_DIR", project.target)
        .status()
        .map_err(|e| format!("Cannot run cargo: {e}"))
}

/// Only rewrite files that changed, so Rust does not rebuild for nothing.
pub fn write_if_changed(path: &Path, content: &str) -> Result<(), String> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    std::fs::write(path, content).map_err(|e| format!("Cannot write {}: {e}", path.display()))
}

/// For `marteko dev` and `marteko build` in a Marteko app: compiles the `.mko`
/// files into a hidden Rust project in `.marteko/app`. On an error, returns it
/// as the user should see it.
pub fn generate_app(config: &crate::config::Config) -> Result<(), String> {
    // Which page is the first one can change while `marteko dev` runs.
    let start = app_start(&config.root, &|p| std::fs::read_to_string(p));
    let start = start.as_ref().or(config.start.as_ref()).expect("a Marteko app has a start file");
    if !start.exists() {
        return Err(format!(
            "There is no page at `/`, where an app starts. Make the file {}, with `page Home` in it.",
            start.display()
        ));
    }
    let files = read_files(start)?;
    let compiled = marteko_lang::compile_app(&files).map_err(|e| render(&e, &files))?;
    if !compiled.page {
        return Err(format!(
            "{} is not a page. Start it with `page` and a name, like `page Home`, and add a `show` block.",
            files[0].0
        ));
    }
    let dir = &config.crate_dir;
    std::fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
    let manifest = format!(
        r#"# Made by Marteko from your .mko files. Do not edit.
[package]
name = "{name}"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
marteko = {{ path = {framework} }}

[workspace]

[profile.release]
opt-level = 3
lto = true
codegen-units = 1
panic = "abort"
strip = true
"#,
        name = config.lib_name.replace('_', "-"),
        framework = crate::config::cargo_path(&crate::new::framework_path()?)?
    );
    write_if_changed(&dir.join("Cargo.toml"), &manifest)?;
    write_if_changed(&dir.join("src").join("lib.rs"), &compiled.rust)?;
    // For `marteko build`: writes the HTML of every page.
    std::fs::create_dir_all(dir.join("src").join("bin")).map_err(|e| e.to_string())?;
    let pages = format!(
        "fn main() {{\n    let folder = std::env::args_os().nth(1).expect(\"a folder\");\n    marteko::ssr::write_pages_with_routes(folder.as_ref(), &{0}::__PAGES, &{0}::__ROUTES).expect(\"the pages cannot be written\");\n}}\n",
        config.lib_name
    );
    write_if_changed(&dir.join("src").join("bin").join("pages.rs"), &pages)?;
    Ok(())
}
