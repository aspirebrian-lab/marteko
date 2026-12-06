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
            .contains("line 2 of a.blast answers this address already")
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
    /// Builds a server and starts it on a free port. Each test has its own name.
    fn start(name: &str, files: &[(String, String)]) -> Running {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..").replace('\\', "/");
        assert_eq!(analyze(files.to_vec()).error, None);
        let rust = blast_lang::compile_files(files).unwrap_or_else(|e| panic!("{e:?}"));

        let dir = std::env::temp_dir().join(format!("blast-server-test-{name}"));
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

/// A server with services, where one part is replaced.
fn services(server: &str, classes: &str) -> String {
    error_in(&[
        ("app.blast", &format!("server Shop\n{server}")),
        ("store.blast", "contract Store\nfunction size\nreturns: Number\nfunction save\ninput: Text name\n"),
        ("classes.blast", classes),
        (
            "list.blast",
            "class ListStore\nacts as: Store\ninput: List of Text names\nkeep: names\n\
             function size\nreturns: Number\n    return count of names\n\
             function save\ninput: Text name\n    add name to names\n",
        ),
    ])
}

#[test]
fn service_rules() {
    let answer = |uses: &str, body: &str| {
        format!("answer load \"/x\"\nuses: {uses}\nreturns: Number\n    {body}\n")
    };
    let store = "one for everyone: ListStore as Store with names empty list\n";
    let none = "class Other\nfunction one\nreturns: Number\n    return 1\n";
    let size = answer("Store store", "return in store size");

    // Someone must give it.
    let e = services(&size, none);
    assert!(e.contains("does not know who gives a Store"), "{e}");
    assert!(e.contains("add `one for everyone: ListStore as Store` in app.blast"), "{e}");
    let e = services(&answer("Other other", "return in other one"), none);
    assert!(e.contains("`one per request: Other`"), "{e}");
    let e = services(&format!("{store}{}", answer("ListStore store", "return in store size")), none);
    assert!(e.contains("write `uses: Store store`"), "{e}");
    let e = services(&format!("{store}{}", answer("Stor store", "return 1")), none);
    assert!(e.contains("did you mean `Store`?"), "{e}");

    // The lines in the server file.
    assert!(services(&format!("{store}{store}{size}"), none).contains("line 2 gives a Store already"));
    assert!(services(&format!("one for everyone: Other as Store\n{size}"), none).contains("Other does not act as Store"));
    assert!(services(&format!("one for everyone: Store\n{size}"), none).contains("is a contract"));
    assert!(services(&format!("one for everyone: Nobody as Store\n{size}"), none).contains("there is no class `Nobody`"));
    assert!(services(&format!("one for everyone: ListStore as Store\n{size}"), none).contains("needs a value for: names"));
    assert!(services(&format!("one for all: ListStore\n{size}"), none).contains("expected `everyone`"));
    assert!(
        error_in(&[("a.blast", "print 1\none per request: Other"), ("b.blast", none)])
            .contains("belongs in the server file")
    );

    // A service is only its functions.
    let wrong = |body: &str| services(&format!("{store}{}", answer("Store store", body)), none);
    assert!(wrong("return store").contains("`store` is a service"));
    assert!(wrong("return in store sise").contains("did you mean `size`?"));
    assert!(wrong("return in store save with \"a\"").contains("expected a Number"));
    assert!(wrong("Number store = 1\n    return store").contains("is a service here already"));
    assert!(wrong("Store other = 1\n    return 1").contains("is a contract"));
    assert!(wrong("in store save\n    return 1").contains("needs 1 input(s)"));
    assert!(
        services(&format!("{store}{size}function f\nuses: Store store\n    return"), none)
            .contains("a function has no services of its own")
    );
}

#[test]
fn services_that_cannot_be_made() {
    let answer = "answer load \"/x\"\nreturns: Number\n    return 1\n";
    let circle = "class A\nuses: B b\nfunction x\n    in b x\nclass B\nuses: A a\nfunction x\n    in a x\n";
    let e = services(&format!("one for everyone: A\nnew every time: B\n{answer}"), circle);
    assert!(e.contains("circle: A, which uses B, which uses A"), "{e}");

    // Also when there is something in between.
    let held = "class A\nuses: B b\nfunction x\n    in b x\nclass B\nuses: C c\nfunction x\n    in c x\nclass C\nfunction x\n    print 1\n";
    let e = services(
        &format!("one for everyone: A\nnew every time: B\none per request: C\n{answer}"),
        held,
    );
    assert!(e.contains("A is one for everyone, but holds one per request"), "{e}");

    let e = services(&format!("{answer}function f\n    A a = new A"), "class A\nuses: A a\nfunction x\n    print 1\n");
    assert!(e.contains("does not know who gives an A"), "{e}");
    let e = services(
        &format!("one per request: A\none per request: C\n{answer}function f\n    A a = new A"),
        "class A\nuses: C c\nfunction x\n    print 1\nclass C\nfunction x\n    print 1\n",
    );
    assert!(e.contains("an A uses services, so BLAST makes it for you"), "{e}");
    assert!(
        error_in(&[("a.blast", "print 1"), ("b.blast", "class A\nuses: A a\nfunction x\n    print 1\n")])
            .contains("only a server has services")
    );
}

#[test]
fn contract_rules() {
    let acts = |functions: &str| {
        error_in(&[
            ("a.blast", "print 1"),
            ("b.blast", "contract Store\nfunction find_it\ninput: Id id\nreturns: Text\n"),
            ("c.blast", &format!("class Memory\nacts as: Store\n{functions}")),
        ])
    };
    let e = acts("function other\n    print 1\n");
    assert!(e.contains("Memory has no function `find_it`"), "{e}");
    assert!(e.contains("`input: Id id` and `returns: Text`"), "{e}");
    let e = acts("function find_it\ninput: Text id\nreturns: Text\n    return id\n");
    assert!(e.contains("is not like `find_it` in Store"), "{e}");
    let e = acts("function find_it\ninput: Id id\nreturns: Text\ncan fail\n    fail \"x\"\n");
    assert!(e.contains("Store says it never does"), "{e}");
    assert!(
        error_in(&[("a.blast", "print 1"), ("c.blast", "class Memory\nacts as: Stor\nfunction x\n    print 1\n")])
            .contains("there is no contract `Stor`")
    );
    assert!(error("contract Store\nprint 1").contains("has no functions"));
    assert!(
        error("contract Store\nfunction size\nreturns: Number\n    return 1").contains("only says what its functions look like")
    );
}

/// How long each kind of service lives, and services that use each other.
#[test]
fn services_live_as_long_as_they_should() {
    let files = files(&[
        (
            "app.blast",
            r#"server Lives
Number start = 10
one for everyone: Counter as Forever with total start
one per request: Request with total 0
new every time: Fresh with total 0
new every time: Reader

answer load "/count"
uses: Forever forever, Request request, Fresh one, Fresh two, Reader reader
returns: List of Number
can fail
    List of Number seen = empty list
    // An input can use the same service
    add in forever more with in forever more with 1 to seen
    add in request more with 1 to seen
    add in reader both to seen
    add in one more with 1 to seen
    add in two more with 1 to seen
    return seen
"#,
        ),
        (
            "classes.blast",
            r#"contract Forever
function more
input: Number by
returns: Number
can fail
function name
input: Text given
returns: Text

class Counter
acts as: Forever
input: Number total
keep: total
// This one never fails, and that is fine
function more
input: Number by
returns: Number
    set total to total + by
    return total
// This one changes its input
function name
input: Text given
returns: Text
    set given to "{given}!"
    return given

class Request
input: Number total
keep: total
function more
input: Number by
returns: Number
    set total to total + by
    return total

class Fresh
input: Number total
keep: total
function more
input: Number by
returns: Number
    set total to total + by
    return total

class Reader
uses: Request request, Forever forever
function both
returns: Number
    Text name = in forever name with "x"
    print name
    return in request more with 10
"#,
        ),
    ]);
    let server = Running::start("lives", &files);
    // 10 + 1 = 11, and 11 + 11 = 22. The reader gets the same Request as the answer.
    assert_eq!(server.ask("GET", "/count", ""), "200 [22,1,11,1,1]");
    // 22 + 1 = 23, and 23 + 23 = 46. The others start again.
    assert_eq!(server.ask("GET", "/count", ""), "200 [46,1,11,1,1]");
}

#[test]
fn what_a_service_is() {
    let seen = analyze(files(&[
        (
            "app.blast",
            "server Shop\none for everyone: Memory as Store\nanswer load \"/x\"\nuses: Store store\nreturns: Number\n    return in store size\n",
        ),
        (
            "b.blast",
            "contract Store\n// How many there are\nfunction size\nreturns: Number\nclass Memory\nacts as: Store\nfunction size\nreturns: Number\n    return 1\n",
        ),
    ]));
    assert_eq!(seen.error, None);
    let store = seen.hover(0, 6, 16).unwrap();
    assert_eq!((store.code.as_str(), store.note.as_str()), ("Store store", "service: one for everyone, given by Memory"));
    let size = seen.hover(0, 6, 22).unwrap();
    assert_eq!(size.code, "function size\nreturns: Number");
    assert_eq!(size.comment, "How many there are");
    assert_eq!(seen.definition(0, 6, 22).unwrap().line, 3);
    assert_eq!(seen.hover(0, 4, 8).unwrap().code, "contract Store\nfunction size");
}

#[test]
fn the_example_answers() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/api");
    let mut files: Vec<(String, String)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "blast"))
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(p).unwrap())
        })
        .collect();
    files.sort_by_key(|(name, _)| name != "api.blast");
    let server = Running::start("example", &files);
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
