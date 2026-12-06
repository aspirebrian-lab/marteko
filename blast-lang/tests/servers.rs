//! Servers: the rules the compiler checks, and the example API answering
//! real requests.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};

use blast_lang::analysis::analyze;

fn files(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(n, s)| (n.to_string(), s.to_string()))
        .collect()
}

fn error_in(list: &[(&str, &str)]) -> String {
    let files = files(list);
    let Err(e) = blast_lang::compile_files(&files) else {
        panic!("expected an error for:\n{}", files[0].1);
    };
    // An editor goes on after an error, but must show the same one.
    assert_eq!(analyze(files).error.as_ref(), Some(&e));
    let text = format!("{} | {}", e.message, e.help.unwrap_or_default());
    assert!(!text.contains("__"), "an internal name is in: {text}");
    text
}

fn error(source: &str) -> String {
    error_in(&[("app.blast", source)])
}

/// A server with these answers.
fn answer(text: &str) -> String {
    format!("server Shop\nNumber total = 0\ntype Item\n    Id id\n{text}")
}

#[test]
fn server_rules() {
    let hello = "answer load \"/hello\"\nreturns: Text\n    return \"hi\"\n";
    assert!(error("server Shop\nNumber n = 1").contains("server Shop answers nothing"));
    assert!(error(hello).contains("`answer` belongs to a server"));
    assert!(
        error(&format!("server Shop\n{hello}{hello}")).contains("line 2 answers this address already")
    );
    assert!(
        error_in(&[("a.blast", "print 1"), ("b.blast", &format!("server Shop\n{hello}"))])
            .contains("must be the start file")
    );
    assert!(
        error_in(&[("a.blast", &format!("server Shop\n{hello}")), ("b.blast", hello)])
            .contains("belongs in the server file")
    );
}

#[test]
fn address_rules() {
    let at = |path: &str| {
        error(&answer(&format!(
            "answer load \"{path}\"\ninput: Id a\nreturns: Id\n    return a"
        )))
    };
    assert!(at("items").contains("an address starts with `/`"));
    assert!(at("/items?a=1").contains("after `?`"));
    assert!(at("/items/").contains("empty part"));
    assert!(at("/my items").contains("cannot be in an address"));
    assert!(at("/docs").contains("BLAST answers \"/docs\" itself"));
    assert!(at("/x{a}").contains("mixes a text and an input"));
    assert!(at("/{a}/{a}").contains("twice"));
    assert!(at("/{b}").contains("not in `input:`"));
}

#[test]
fn input_and_output_rules() {
    let wrong = |text: &str| error(&answer(text));
    assert!(wrong("answer load \"/x\"\n    set total to 1").contains("must give something back"));
    assert!(
        wrong("answer load \"/x\"\ninput: Item item\nreturns: Id\n    return id of item")
            .contains("cannot be sent with `load`")
    );
    assert!(
        wrong("answer post \"/x/{item}\"\ninput: Item item\n    set total to 1")
            .contains("does not fit in an address")
    );
    assert!(
        wrong("answer post \"/x\"\ninput: Item one, Item two\n    set total to 1")
            .contains("`post` sends one thing")
    );
    assert!(
        error_in(&[
            (
                "app.blast",
                "server Shop\nanswer load \"/x\"\nreturns: Till\n    return new Till with money 1",
            ),
            ("till.blast", "class Till\ninput: Number money\nkeep: money"),
        ])
        .contains("a Till cannot be sent yet")
    );
    // Mistakes inside an answer are about the answer, not about its inside name.
    wrong("answer load \"/x\"\nreturns: Number\n    return \"text\"");
    wrong("answer load \"/x\"\nreturns: Number\n    set total to 1");
    wrong("answer load \"/x\"\nreturns: Number\n    return totl");
    wrong("answer load \"/x\"\nreturns: Number\n    fail \"no\"");
}

#[test]
fn reading_goes_together_and_changing_goes_alone() {
    let source = answer(
        "answer load \"/total\"\nreturns: Number\n    return total\n\
         answer post \"/more\"\nreturns: Number\n    more\n    return total\n\
         function more\n    set total to total + 1\n",
    );
    let rust = blast_lang::compile(&source, "app.blast")
        .unwrap_or_else(|e| panic!("{}", e.render("app.blast", &source)));
    assert!(rust.contains("__kept.read().__answer0()"), "{rust}");
    assert!(rust.contains("__kept.change().__answer1()"), "{rust}");
}

/// Stops the server, also when the test fails.
struct Running(Child, u16);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Running {
    /// Builds the example and starts it on a free port.
    fn start() -> Running {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..").replace('\\', "/");
        let read = |n: &str| std::fs::read_to_string(format!("{root}/examples/api/{n}")).unwrap();
        let (api, types) = (read("api.blast"), read("types.blast"));
        let files = files(&[("api.blast", &api), ("types.blast", &types)]);
        assert_eq!(analyze(files.clone()).error, None);
        let rust = blast_lang::compile_files(&files).unwrap_or_else(|e| panic!("{e:?}"));

        let dir = std::env::temp_dir().join("blast-server-test");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), rust).unwrap();
        let manifest = format!(
            "[package]\nname = \"blast-server-test\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n[dependencies]\nblast = {{ path = '{root}/blast' }}\nblast-server = {{ path = '{root}/blast-server' }}\n"
        );
        std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        let built = Command::new("cargo")
            .args(["build", "--quiet", "--offline", "--manifest-path"])
            .arg(dir.join("Cargo.toml"))
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .output()
            .expect("cargo");
        let messages = String::from_utf8_lossy(&built.stderr);
        assert!(built.status.success(), "{messages}");
        assert!(!messages.contains("warning"), "{messages}");

        let exe = format!("target/debug/blast-server-test{}", std::env::consts::EXE_SUFFIX);
        let mut child = Command::new(dir.join(exe))
            .env("PORT", "0")
            .env_remove("HOST")
            .env_remove("BLAST_DOCS")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        out.read_line(&mut line).unwrap();
        let port = line.trim().rsplit(':').next().unwrap().parse();
        // Keep reading, so the server can keep printing.
        std::thread::spawn(move || std::io::copy(&mut out, &mut std::io::sink()));
        Running(child, port.unwrap_or_else(|_| panic!("no port in {line:?}")))
    }

    /// "status body"
    fn ask(&self, method: &str, path: &str, body: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", self.1)).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        format!("{} {body}", head.split(' ').nth(1).unwrap())
    }
}

#[test]
fn the_example_answers() {
    let server = Running::start();
    let messages = "/api/channels/1/messages";
    assert_eq!(
        server.ask("GET", "/api/search?search=gen", ""),
        r#"200 [{"id":1,"name":"general","topic":"Everything"}]"#
    );
    assert_eq!(server.ask("GET", messages, ""), r#"200 {"messages":[]}"#);
    assert_eq!(
        server.ask("POST", messages, r#"{"author":"Bo","text":"hi"}"#),
        r#"200 {"id":1,"author":"Bo","text":"hi","channel_id":1}"#
    );
    assert_eq!(
        server.ask("POST", messages, r#"{"author":"Bo","text":""}"#),
        r#"400 {"error":"write something first"}"#
    );
    assert_eq!(
        server.ask("GET", "/api/channels/9/messages", ""),
        r#"400 {"error":"there is no channel 9"}"#
    );
    let api = server.ask("GET", "/openapi.json", "");
    assert!(api.contains("A small chat: channels, and the messages in them"));
    assert!(api.contains("What the channel is about"));

    // Many visitors at once: no message gets lost, and every number is used once.
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..25 {
                    let sent = server.ask("POST", messages, r#"{"author":"Al","text":"x"}"#);
                    assert!(sent.starts_with("200"), "{sent}");
                }
            });
        }
    });
    let all = server.ask("GET", messages, "");
    for id in 1..=201 {
        assert_eq!(all.matches(&format!("{{\"id\":{id},")).count(), 1, "{id}");
    }
}
