//! `marteko lsp`: a language server. An editor starts it and talks to it over
//! stdin and stdout with the Language Server Protocol (JSON messages).
//!
//! It shows the error while you type, tells what a name is (hover) and jumps
//! to where it was made (go to definition). The compiler does the real work:
//! see `marteko_lang::analysis`.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use marteko::json::{Json, parse};
use marteko_lang::analysis::{Analysis, Place, analyze};

use crate::lang;

/// The language server answers until the editor says `exit` or goes away.
pub fn run() -> Result<(), String> {
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let mut server = Server::default();
    while let Some(text) = read_message(&mut input).map_err(|e| e.to_string())? {
        let message = match parse(&text) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("marteko lsp: a message that is not JSON: {e}");
                continue;
            }
        };
        if message.get("method").as_str() == Some("exit") {
            break;
        }
        for reply in server.handle(&message) {
            let body = reply.to_string();
            write!(output, "Content-Length: {}\r\n\r\n{body}", body.len())
                .and_then(|()| output.flush())
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// One message: headers, an empty line, and `Content-Length` bytes.
fn read_message(input: &mut impl BufRead) -> std::io::Result<Option<String>> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    Ok(Some(String::from_utf8_lossy(&body).into_owned()))
}

#[derive(Default)]
struct Server {
    /// The files that are open in the editor, with text that may not be saved.
    open: HashMap<PathBuf, String>,
    /// Per start file: the program as it is now.
    now: HashMap<PathBuf, Analysis>,
    /// Per start file: the last time every name was known. While a line is
    /// half typed, the other lines are still answered from this.
    before: HashMap<PathBuf, Analysis>,
}

impl Server {
    /// The messages to send back.
    fn handle(&mut self, message: &Json) -> Vec<Json> {
        let params = message.get("params");
        let doc = params.get("textDocument");
        let uri = doc.get("uri").as_str().unwrap_or("");
        let path = path_of(uri);
        let result = match message.get("method").as_str().unwrap_or("") {
            "initialize" => Json::object([
                (
                    "capabilities",
                    Json::object([
                        // 1: the editor sends the whole text after a change.
                        ("textDocumentSync", Json::from(1)),
                        ("hoverProvider", Json::from(true)),
                        ("definitionProvider", Json::from(true)),
                    ]),
                ),
                (
                    "serverInfo",
                    Json::object([
                        ("name", "marteko"),
                        ("version", env!("CARGO_PKG_VERSION")),
                    ].map(|(k, v)| (k, Json::from(v)))),
                ),
            ]),
            "shutdown" => Json::Null,
            "textDocument/hover" => path
                .and_then(|p| self.hover(&p, params.get("position")))
                .unwrap_or(Json::Null),
            "textDocument/definition" => path
                .and_then(|p| self.definition(&p, uri, params.get("position")))
                .unwrap_or(Json::Null),
            "textDocument/didOpen" => {
                let text = doc.get("text").as_str().unwrap_or("").to_string();
                return self.changed(path, uri, Some(text));
            }
            "textDocument/didChange" => {
                let last = params.get("contentChanges").as_array().last();
                let text = last.and_then(|c| c.get("text").as_str());
                return text.map_or(Vec::new(), |t| self.changed(path, uri, Some(t.into())));
            }
            "textDocument/didClose" => return self.changed(path, uri, None),
            // A question must get an answer; news can be ignored.
            _ if message.get("id").is_null() => return Vec::new(),
            other => {
                let error = Json::object([
                    ("code", Json::from(-32601)),
                    ("message", Json::from(format!("`{other}` is not supported"))),
                ]);
                return vec![Json::object([
                    ("jsonrpc", Json::from("2.0")),
                    ("id", message.get("id").clone()),
                    ("error", error),
                ])];
            }
        };
        vec![Json::object([
            ("jsonrpc", Json::from("2.0")),
            ("id", message.get("id").clone()),
            ("result", result),
        ])]
    }

    /// A file has a new text (`None`: closed, so the text on disk counts).
    /// Checks its program and gives the errors of every file in it.
    fn changed(&mut self, path: Option<PathBuf>, uri: &str, text: Option<String>) -> Vec<Json> {
        let Some(path) = path else {
            return Vec::new(); // not on disk, so it is not part of a program
        };
        match text {
            Some(t) => self.open.insert(normal(&path), t),
            None => self.open.remove(&normal(&path)),
        };
        let start = self.start(&path);
        let own = lang::name_in(lang::program_folder(&start), &path);
        let files = match lang::read_files_with(&start, &|p| self.text(p)) {
            Ok(files) => files,
            Err(e) => {
                eprintln!("marteko lsp: {e}");
                return Vec::new();
            }
        };
        let seen = analyze(files);
        let news = seen
            .files
            .iter()
            .map(|(name, source)| {
                let errors: Vec<Json> = seen
                    .error
                    .iter()
                    .filter(|e| e.file.as_ref().unwrap_or(&seen.files[0].0) == name)
                    .map(|e| diagnostic(e, source))
                    .collect();
                Json::object([
                    ("jsonrpc", Json::from("2.0")),
                    ("method", Json::from("textDocument/publishDiagnostics")),
                    (
                        "params",
                        Json::object([
                            ("uri", Json::from(sibling(uri, &own, name))),
                            ("diagnostics", Json::Array(errors)),
                        ]),
                    ),
                ])
            })
            .collect();
        let start = normal(&start);
        if let Some(old) = self.now.insert(start.clone(), seen)
            && old.whole
        {
            self.before.insert(start, old);
        }
        news
    }

    fn start(&self, path: &Path) -> PathBuf {
        lang::start_file(path, &|p| self.text(p))
    }

    /// What is in the editor, or else on disk.
    fn text(&self, path: &Path) -> std::io::Result<String> {
        match self.open.get(&normal(path)) {
            Some(t) => Ok(t.clone()),
            None => std::fs::read_to_string(path),
        }
    }

    /// Asks `question` about the name at `position`. Gives the answer, and
    /// the analysis it came from with the one of now, to translate places.
    fn ask<T>(
        &self,
        path: &Path,
        position: &Json,
        question: impl Fn(&Analysis, usize, usize, usize) -> Option<T>,
    ) -> Option<(T, &Analysis, &Analysis)> {
        let start = self.start(path);
        let name = &lang::name_in(lang::program_folder(&start), path);
        let start = normal(&start);
        let now = self.now.get(&start)?;
        let file = file_index(now, name)?;
        let line = position.get("line").as_u64()? as usize;
        let units = position.get("character").as_u64()? as usize;
        let text = now.files[file].1.lines().nth(line)?;
        let col = chars_before(text, units) + 1;
        if let Some(answer) = question(now, file, line + 1, col) {
            return Some((answer, now, now));
        }
        if now.whole {
            return None;
        }
        // The error is too early to know every name: look in the last program
        // where they were known, if this line was the same then.
        let before = self.before.get(&start)?;
        let old_file = file_index(before, name)?;
        let old_line = same_line(&now.files[file].1, &before.files[old_file].1, line)?;
        let answer = question(before, old_file, old_line + 1, col)?;
        Some((answer, before, now))
    }

    fn hover(&self, path: &Path, position: &Json) -> Option<Json> {
        let (hover, from, _) = self.ask(path, position, Analysis::hover)?;
        let mut text = format!("```marteko\n{}\n```", hover.code);
        for more in [hover.note, hover.comment] {
            if !more.is_empty() {
                text.push_str("\n\n");
                // Every line of a comment stays a line.
                text.push_str(&more.replace('\n', "  \n"));
            }
        }
        // The marked name is on the line that was asked about.
        let line = position.get("line").as_u64()? as usize;
        let source = from.files[hover.place.file].1.lines().nth(hover.place.line - 1)?;
        Some(Json::object([
            (
                "contents",
                Json::object([
                    ("kind", Json::from("markdown")),
                    ("value", Json::from(text)),
                ]),
            ),
            (
                "range",
                range(line, source, hover.place.col, hover.place.len),
            ),
        ]))
    }

    fn definition(&self, path: &Path, uri: &str, position: &Json) -> Option<Json> {
        let (place, from, now) = self.ask(path, position, Analysis::definition)?;
        let Place { file, line, col, len } = place;
        let (name, source) = &from.files[file];
        let own = lang::name_in(lang::program_folder(&self.start(path)), path);
        let text = &now.files[file_index(now, name)?].1;
        let here = same_line(source, text, line - 1)?;
        Some(Json::object([
            ("uri", Json::from(sibling(uri, &own, name))),
            ("range", range(here, text.lines().nth(here)?, col, len)),
        ]))
    }
}

fn file_index(a: &Analysis, name: &str) -> Option<usize> {
    a.files
        .iter()
        .position(|(n, _)| n == name || cfg!(windows) && n.eq_ignore_ascii_case(name))
}

/// Where line `line` (from 0) of `from` is in `to`: the lines above and below
/// what was changed are the same. `None` for a line that was changed.
fn same_line(from: &str, to: &str, line: usize) -> Option<usize> {
    let from: Vec<&str> = from.lines().collect();
    let to: Vec<&str> = to.lines().collect();
    let above = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    if line < above {
        return Some(line);
    }
    let below = from.iter().rev().zip(to.iter().rev());
    let below = below.take_while(|(a, b)| a == b).count();
    let left = from.len().checked_sub(line)?;
    (left >= 1 && left <= below).then(|| to.len() - left)
}

fn diagnostic(e: &marteko_lang::Error, source: &str) -> Json {
    let line = e.line.saturating_sub(1);
    let text = source.lines().nth(line).unwrap_or("");
    let message = match &e.help {
        Some(help) => format!("{}\nhelp: {help}", e.message),
        None => e.message.clone(),
    };
    Json::object([
        ("range", range(line, text, e.col, e.len)),
        ("severity", Json::from(1)),
        ("source", Json::from("marteko")),
        ("message", Json::from(message)),
    ])
}

/// A part of one line. Marteko counts characters from 1; the protocol counts
/// UTF-16 units from 0.
fn range(line: usize, text: &str, col: usize, len: usize) -> Json {
    let start = col.saturating_sub(1);
    let units = |chars: usize| -> usize {
        let inside: usize = text.chars().take(chars).map(char::len_utf16).sum();
        inside + chars.saturating_sub(text.chars().count())
    };
    let at = |character: usize| {
        Json::object([
            ("line", Json::from(line)),
            ("character", Json::from(character)),
        ])
    };
    Json::object([
        ("start", at(units(start))),
        ("end", at(units(start + len))),
    ])
}

/// How many characters are before this many UTF-16 units.
fn chars_before(text: &str, units: usize) -> usize {
    let mut passed = 0;
    text.chars()
        .take_while(|c| {
            passed += c.len_utf16();
            passed <= units
        })
        .count()
}

/// `file:///c%3A/projects/app.mko` as a path. `None` for a file that is not
/// on disk (yet).
fn path_of(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::new();
    let mut left = rest.as_bytes();
    while let [first, tail @ ..] = left {
        left = tail;
        let hex = (*first == b'%')
            .then(|| tail.get(..2))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(b) => {
                bytes.push(b);
                left = &tail[2..];
            }
            None => bytes.push(*first),
        }
    }
    let text = String::from_utf8(bytes).ok()?;
    let path = if !cfg!(windows) {
        text
    } else if let Some(drive) = text.strip_prefix('/') {
        drive.to_string() // `/c:/projects`
    } else {
        format!("//{text}") // another computer: `//server/share`
    };
    Some(PathBuf::from(path))
}

/// To look up a file: the same file always has the same path here. Windows does not care about
/// capital letters, and editors write `c:` and `C:`.
fn normal(path: &Path) -> PathBuf {
    if !cfg!(windows) {
        return path.to_path_buf();
    }
    PathBuf::from(path.to_string_lossy().replace('\\', "/").to_lowercase())
}

/// The URI of the file `name` of a program. `uri` is that of `own`, another file of it.
fn sibling(uri: &str, own: &str, name: &str) -> String {
    let above = own.split('/').count();
    let folder = uri.rsplitn(above + 1, '/').nth(above).unwrap_or("");
    let mut out = format!("{folder}/");
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "type Channel\n    Text name\n\nChannel one = new Channel with name \"é𝄞\"\nprint \"é𝄞 {name of one}\"\nBook book = new Book with owner \"Ada\"\nprint in book title\n";
    const BOOK: &str =
        "class Book\ninput: Text owner\nkeep: owner\n\nfunction title\nreturns: Text\n    return owner\n";

    struct Editor {
        server: Server,
        folder: String,
    }

    impl Editor {
        /// A folder with a program, like an editor opens it.
        fn new(test: &str, files: &[(&str, &str)]) -> Editor {
            let dir = std::env::temp_dir().join(format!("marteko lsp {test} {}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (name, text) in files {
                std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
                std::fs::write(dir.join(name), text).unwrap();
            }
            let path = dir.to_string_lossy().replace('\\', "/").replace(' ', "%20");
            let path = path.replacen(':', "%3A", 1);
            let slash = if path.starts_with('/') { "" } else { "/" };
            Editor {
                server: Server::default(),
                folder: format!("file://{slash}{path}/"),
            }
        }

        fn send(&mut self, method: &str, params: String) -> Vec<Json> {
            let text = format!(r#"{{"id":1,"method":"textDocument/{method}","params":{params}}}"#);
            self.server.handle(&parse(&text).unwrap())
        }

        /// The errors per file: `name: line:from-to message`.
        fn change(&mut self, name: &str, text: &str) -> Vec<String> {
            let params = format!(
                r#"{{"textDocument":{{"uri":"{}{name}"}},"contentChanges":[{{"text":{}}}]}}"#,
                self.folder,
                Json::from(text)
            );
            let news = self.send("didChange", params);
            let mut out = Vec::new();
            for n in &news {
                let p = n.get("params");
                let name = p.get("uri").as_str().unwrap().strip_prefix(&self.folder);
                for d in p.get("diagnostics").as_array() {
                    let message = d.get("message").as_str().unwrap();
                    out.push(format!(
                        "{}: {} {}",
                        name.unwrap(),
                        show(d.get("range")),
                        message.lines().next().unwrap()
                    ));
                }
            }
            out
        }

        fn ask(&mut self, method: &str, name: &str, line: usize, character: usize) -> Json {
            let params = format!(
                r#"{{"textDocument":{{"uri":"{}{name}"}},"position":{{"line":{line},"character":{character}}}}}"#,
                self.folder
            );
            self.send(method, params)[0].get("result").clone()
        }

        fn hover(&mut self, name: &str, line: usize, character: usize) -> String {
            let h = self.ask("hover", name, line, character);
            match h.get("contents").get("value").as_str() {
                Some(text) => format!("{} {text}", show(h.get("range"))),
                None => "nothing".into(),
            }
        }

        fn jump(&mut self, name: &str, line: usize, character: usize) -> String {
            let d = self.ask("definition", name, line, character);
            match d.get("uri").as_str() {
                Some(uri) => {
                    let name = uri.strip_prefix(&self.folder).unwrap();
                    format!("{name} {}", show(d.get("range")))
                }
                None => "nowhere".into(),
            }
        }
    }

    fn show(range: &Json) -> String {
        let n = |side: &str, what: &str| range.get(side).get(what).as_u64().unwrap();
        format!(
            "{}:{}-{}",
            n("start", "line"),
            n("start", "character"),
            n("end", "character")
        )
    }

    #[test]
    fn hover_and_definition() {
        let mut e = Editor::new("names", &[("my app.mko", APP), ("book.mko", BOOK)]);
        let app = "my%20app.mko";
        assert_eq!(e.change(app, APP), Vec::<String>::new());
        // 𝄞 counts as two in the protocol.
        assert_eq!(e.hover(app, 4, 13), "4:12-16 ```marteko\nText name\n```\n\nfield of Channel");
        assert_eq!(e.jump(app, 4, 13), "my%20app.mko 1:9-13");
        assert_eq!(e.jump(app, 6, 16), "book.mko 4:9-14");
        assert_eq!(e.hover(app, 6, 1), "nothing");
        assert_eq!(e.jump(app, 99, 0), "nowhere");
        // From the class file, which was never opened before.
        assert_eq!(e.jump("book.mko", 6, 12), "book.mko 1:12-17");

        // Capital letters in a file name stay as they are.
        let mut e = Editor::new("capitals", &[("App.mko", APP), ("Book.mko", BOOK)]);
        assert_eq!(e.change("App.mko", APP), Vec::<String>::new());
        assert_eq!(e.change("Book.mko", BOOK), Vec::<String>::new());
        assert_eq!(e.jump("App.mko", 6, 16), "Book.mko 4:9-14");
    }

    #[test]
    fn errors_with_unsaved_text() {
        let mut e = Editor::new("errors", &[("app.mko", APP), ("book.mko", BOOK)]);
        assert!(e.change("app.mko", APP).is_empty());
        let wrong = BOOK.replace("return owner", "return 1");
        assert_eq!(
            e.change("book.mko", &wrong),
            ["book.mko: 6:11-12 expected a Text, but this is a Number"]
        );
        // The other file sees the unsaved text, and a closed file does not count.
        assert_eq!(e.change("app.mko", APP).len(), 1);
        let uri = format!(r#"{{"textDocument":{{"uri":"{}book.mko"}}}}"#, e.folder);
        e.send("didClose", uri);
        assert!(e.change("app.mko", APP).is_empty());
    }

    #[test]
    fn an_app_with_folders() {
        let home = "page Home at \"/\"\nshow\n    use Menu\n";
        let menu = "part Menu\nText word = \"x\"\nshow\n    link word to Home\n";
        let files = [("Marteko.toml", ""), ("pages/home.mko", home), ("parts/menu.mko", menu), ("public/old.mko", "?")];
        let mut e = Editor::new("folders", &files);

        assert!(e.change("parts/menu.mko", menu).is_empty());
        assert_eq!(e.jump("parts/menu.mko", 3, 18), "pages/home.mko 0:5-9");
        assert_eq!(e.jump("pages/home.mko", 2, 10), "parts/menu.mko 0:5-9");
        assert_eq!(
            e.change("parts/menu.mko", &menu.replace("to Home", "to Hme")),
            ["parts/menu.mko: 3:17-20 there is no page Hme"]
        );
    }

    #[test]
    fn project_boundaries_with_unsaved_rules() {
        let manifest = "architecture Clean\nproject Domain at \"domain\" as domain\nproject Startup at \"startup\" as startup\nreference Startup to Domain\nexport Domain Price\n";
        let start = "Price value = new Price with cents 3\nprint cents of value\n";
        let mut editor = Editor::new("architecture", &[
            ("Marteko.toml", "start = \"startup/app.mko\""),
            ("architecture.mko", manifest),
            ("startup/app.mko", start),
            ("domain/price.mko", "type Price\n    Number cents\n"),
        ]);
        assert!(editor.change("startup/app.mko", start).is_empty());
        let private = manifest.replace("export Domain Price\n", "");
        assert_eq!(
            editor.change("architecture.mko", &private),
            ["startup/app.mko: 0:0-5 Domain does not export `Price`"]
        );
        assert!(editor.change("architecture.mko", manifest).is_empty());
    }

    #[test]
    fn settings() {
        let app = "server Shop\nanswer load \"/x\"\nuses: Mail mail\nreturns: Text\n    return url of mail\n";
        let good = "environments: dev, prd\nsettings Mail\n    Text url = \"a\"\n";
        let mut e = Editor::new("settings", &[("shop.mko", app), ("app.settings", good)]);
        // The settings are opened first: their program is found by itself.
        assert!(e.change("app.settings", good).is_empty());
        assert_eq!(e.jump("shop.mko", 4, 12), "app.settings 2:9-12");
        assert_eq!(e.hover("app.settings", 2, 10), "2:9-12 ```marteko\nText url\n```\n\nfield of Mail");
        assert_eq!(
            e.change("app.settings", &format!("{good}        prod = \"b\"\n")),
            ["app.settings: 3:8-12 there is no environment `prod`"]
        );
        // A name that is gone is an error where it is used.
        let gone = e.change("app.settings", &good.replace("url", "address"));
        assert!(gone[0].starts_with("shop.mko: 4:11-14"), "{gone:?}");
    }

    #[test]
    fn a_line_that_is_half_typed() {
        let mut e = Editor::new("typing", &[("app.mko", APP), ("book.mko", BOOK)]);
        e.change("app.mko", APP);
        // Two new lines above `print in book title`; the last cannot be read.
        for text in ["Text x = \"a\"\nprint x.", "Text x = \"a\"\nprint \"open"] {
            let typed = APP.replace("Book book", &format!("{text}\nBook book"));
            assert_eq!(e.change("app.mko", &typed).len(), 1);
            assert_eq!(e.jump("app.mko", 8, 16), "book.mko 4:9-14");
            assert_eq!(e.jump("app.mko", 8, 10), "app.mko 7:5-9");
            assert_eq!(e.hover("app.mko", 5, 5), "nothing");
        }
    }

    #[test]
    fn same_lines() {
        assert_eq!(same_line("a\nb\nc", "a\nx\ny\nc", 0), Some(0));
        assert_eq!(same_line("a\nb\nc", "a\nx\ny\nc", 1), None);
        assert_eq!(same_line("a\nb\nc", "a\nx\ny\nc", 2), Some(3));
        assert_eq!(same_line("a\nb\nc", "a", 2), None);
        assert_eq!(same_line("a", "a", 5), None);
    }

    #[test]
    fn messages() {
        let text = "Content-Length: 3\r\nContent-Type: x\r\n\r\n{é";
        let mut input = text.as_bytes();
        assert_eq!(read_message(&mut input).unwrap().as_deref(), Some("{é"));
        assert_eq!(read_message(&mut input).unwrap(), None);
        // A question that is not known gets an error, news does not.
        let mut s = Server::default();
        let ask = |s: &mut Server, t: &str| s.handle(&parse(t).unwrap());
        let reply = ask(&mut s, r#"{"id":7,"method":"what"}"#);
        assert_eq!(reply[0].get("id").as_u64(), Some(7));
        assert!(!reply[0].get("error").is_null());
        assert!(ask(&mut s, r#"{"method":"initialized","params":{}}"#).is_empty());
        let reply = ask(&mut s, r#"{"id":0,"method":"initialize","params":{}}"#);
        let can = reply[0].get("result").get("capabilities");
        assert_eq!(can.get("hoverProvider").as_bool(), Some(true));
    }
}
