//! `marteko publish`: a program as a container image for Linux, ready for the cloud.

use std::path::Path;

use crate::image::{DATA, Image, Wanted};
use crate::linux::{self, ARM, X64};
use crate::registry::{self, Address};

const HOW: &str = "Like this: marteko publish shop.mko\nOr send it at once: marteko publish shop.mko to shop.azurecr.io/shop:1";

pub fn run(args: &[String]) -> Result<(), String> {
    let arm = args.iter().any(|a| a == "--arm");
    if let Some(other) = args.iter().find(|a| a.starts_with('-') && *a != "--arm") {
        return Err(format!("`marteko publish` does not know {other}.\n{HOW}"));
    }
    let words: Vec<&str> = args.iter().map(String::as_str).filter(|a| !a.starts_with('-')).collect();
    let (path, to) = match words[..] {
        [] => (".", None),
        ["to", to] => (".", Some(to)),
        [path] => (path, None),
        [path, "to", to] => (path, Some(to)),
        _ => return Err(HOW.to_string()),
    };
    // Before the long work: a wrong address is known at once.
    let to = to.map(Address::read).transpose()?;

    let start = crate::lang::find_start(Path::new(path))?;
    let files = crate::lang::read_files(&start)?;
    let compiled = marteko_lang::compile_app(&files).map_err(|e| {
        eprint!("\n{}", crate::lang::render(&e, &files));
        "Nothing was published. Fix the line above and try again.".to_string()
    })?;
    if compiled.page {
        return Err("This is a page, for the browser. Run `marteko build` in its folder: what is in dist/ can go on any web server.".into());
    }

    let project = crate::lang::make_project(&start, "-publish", &compiled)?;
    let processor = if arm { ARM } else { X64 };
    let program = linux::build(&project.dir, &project.name, &project.target, processor)?;
    let program = std::fs::read(&program).map_err(|e| format!("Cannot read {}: {e}", program.display()))?;

    let short = image_name(&start);
    let name = to.as_ref().map_or(format!("{short}:latest"), Address::full);
    let wanted = Wanted {
        name: &name,
        processor: processor.name,
        environment: environment(compiled.server),
        server: compiled.server,
    };
    let image = Image::new(&program, &wanted)?;
    let file = image.file(&wanted)?;
    let dist = crate::lang::folder_of(&start).join("dist");
    std::fs::create_dir_all(&dist).map_err(|e| format!("Cannot make {}: {e}", dist.display()))?;
    let place = dist.join(format!("{short}.tar"));
    std::fs::write(&place, &file).map_err(|e| format!("Cannot write {}: {e}", place.display()))?;
    println!("  {}: {:.1} MB, for Linux ({})", place.display(), file.len() as f64 / 1e6, processor.name);

    if let Some(to) = to {
        println!("  Sending it to {}...", to.full());
        registry::push(&image, &to, &project.dir)?;
        println!("  It is there: {}", to.full());
        println!("  Exactly this one: {}", image.manifest.digest);
    } else {
        println!("\n  Try it with Docker:");
        println!("    docker load -i {}", place.display());
        let port = if compiled.server { " -p 8080:8080" } else { "" };
        let data = if compiled.file { format!(" -v {short}:{DATA}") } else { String::new() };
        let environment = if compiled.environment.is_some() { " -e MARTEKO_ENV=..." } else { "" };
        println!("    docker run --rm{port}{data}{environment} {name}\n");
    }
    if compiled.environment.is_some() {
        println!("  It wants to know where it runs: set MARTEKO_ENV to a name from app.settings.");
    }
    if compiled.file {
        let far = compiled.postgres || compiled.sqlserver || compiled.mongodb || compiled.own_azure;
        let when = match (far, compiled.own) {
            (false, _) => "The",
            (true, false) => "With sqlite, the",
            (true, true) => "With only `marteko` or sqlite, the",
        };
        println!("  {when} database is in {DATA}. Keep that folder on a disk that stays, and run one copy.");
    }
    Ok(())
}

/// What the program gets when nobody says otherwise.
fn environment(server: bool) -> &'static [(&'static str, &'static str)] {
    if server {
        // The documentation is for who makes the server. `MARTEKO_DOCS=on` shows it.
        &[("HOST", "0.0.0.0"), ("PORT", "8080"), ("MARTEKO_DATA", DATA), ("MARTEKO_DOCS", "off"), ("MARTEKO_LOG_FORMAT", "json")]
    } else {
        &[("MARTEKO_DATA", DATA)]
    }
}

/// `My Shop.mko` becomes `my-shop`.
fn image_name(start: &Path) -> String {
    let stem = start.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let words = stem.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty());
    let name = words.collect::<Vec<_>>().join("-").to_lowercase();
    if name.is_empty() { "app".to_string() } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(image_name(Path::new("x/My Shop.mko")), "my-shop");
        assert_eq!(image_name(Path::new("_api_.mko")), "api");
        assert_eq!(image_name(Path::new("é.mko")), "app");
    }

    #[test]
    fn says_how() {
        let run = |words: &[&str]| {
            run(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>()).unwrap_err()
        };
        assert!(run(&["a.mko", "b.mko"]).contains("Like this"));
        assert!(run(&["a.mko", "--fast"]).contains("--fast"));
        assert!(run(&["a.mko", "to", "shop"]).contains("registry"));
    }
}
