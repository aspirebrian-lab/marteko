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
            .contains("does not fit in an address")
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
    assert!(rust.contains("__kept.read().__answer0(&__Request::default())"), "{rust}");
    assert!(rust.contains("__kept.change().__answer1(&__Request::default())"), "{rust}");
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

    fn listen(&self, path: &str) -> Live {
        let mut stream = TcpStream::connect(("127.0.0.1", self.1)).unwrap();
        stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        write!(stream, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut live = Live(BufReader::new(stream));
        assert_eq!(live.line(), "HTTP/1.1 200 OK");
        while !live.line().is_empty() {}
        live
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

/// An open `answer listen`.
struct Live(BufReader<TcpStream>);

impl Live {
    fn line(&mut self) -> String {
        let mut line = String::new();
        self.0.read_line(&mut line).unwrap();
        line.trim_end().to_string()
    }

    /// The next news.
    fn next(&mut self) -> String {
        loop {
            if let Some(json) = self.line().strip_prefix("data: ") {
                return json.to_string();
            }
        }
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
    let mut events = server.listen("/api/events");
    let mut second = server.listen("/api/channels/2/live");
    assert_eq!(
        server.ask("POST", messages, r#"{"author":"Bo","text":"hi"}"#),
        r#"200 {"id":1,"author":"Bo","text":"hi","channel_id":1}"#
    );
    assert_eq!(
        server.ask("POST", messages, r#"{"author":"Bo","text":""}"#),
        r#"400 {"error":"`text` is empty"}"#
    );
    assert_eq!(
        server.ask("POST", messages, r#"{"author":"Bo","text":"Bo"}"#),
        r#"400 {"error":"say more than your name"}"#
    );
    assert_eq!(
        server.ask("GET", "/api/channels/9/messages", ""),
        r#"400 {"error":"there is no channel 9"}"#
    );
    let message = r#"{"id":1,"author":"Bo","text":"hi","channel_id":1}"#;
    assert_eq!(events.next(), format!(r#"{{"type":"message","message":{message}}}"#));
    server.ask("POST", "/api/channels/2/messages", r#"{"author":"Bo","text":"two"}"#);
    assert_eq!(second.next(), r#"{"id":2,"author":"Bo","text":"two","channel_id":2}"#);
    assert!(server.ask("GET", "/api/channels/9/live", "").starts_with("400"));
    let api = server.ask("GET", "/openapi.json", "");
    assert!(api.contains("text/event-stream"));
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
    for id in (1..=202).filter(|id| *id != 2) {
        assert_eq!(all.matches(&format!("{{\"id\":{id},")).count(), 1, "{id}");
    }
}

/// A server with the event Paid, the action Pay, and this.
fn acting(text: &str) -> String {
    error(&format!(
        "server Shop\nNumber total = 0\ntype Item\n    Id id\n    Text name\nevent Paid\n    Number amount\n\
         action Pay\ninput: Number amount\n    announce new Paid with amount amount\nanswer post \"/pay\"\n    run Pay with 1\n{text}"
    ))
}

#[test]
fn action_rules() {
    let answer = |line: &str| acting(&format!("answer post \"/x\"\n    {line}\n"));
    assert!(answer("run Pya with 1").contains("did you mean `Pay`?"));
    assert!(answer("run Refund").contains("there is no action `Refund`"));
    answer("run Pay");
    answer("run Pay with \"a\"");
    answer("Text paid = run Pay with 1");
    acting("action Ask\nreturns: Number\n    return 1\nanswer post \"/x\"\n    Text paid = run Ask\n");
    acting("action Ask
returns: Number
    return 1
answer post \"/x\"
    Text paid = run Ask
");
    assert!(acting("action Pay\n    set total to 1\n").contains("already has a function `Pay`"));
    assert!(acting("action Item\n    set total to 1\n").contains("`Item` exists already"));
    acting("action Lose\n    fail \"no\"\nanswer post \"/x\"\n    run Lose\n");
    // An action that can fail must be handled.
    acting("action Lose\ncan fail\n    fail \"no\"\nanswer post \"/x\"\n    run Lose\n");
    // A `before` block that can fail makes every action fail.
    acting("before every action\ncan fail\n    fail \"closed\"\nanswer post \"/x\"\n    run Pay with 1\n");
    acting("after every action\ncan fail\n    fail \"closed\"\nanswer post \"/x\"\n    run Pay with 1\n");

    assert!(error("action Pay\n    print 1\n").contains("`action` belongs to a server"));
    assert!(error("event Paid\n    Number amount\n").contains("`event` belongs to a server"));
    assert!(error("before every action\n    print action\n").contains("belongs to a server"));
    let shop = "server Shop\naction Pay\n    print 1\nanswer post \"/x\"\n    run Pay\n";
    let class = "class Till\nfunction open\n    run Pay\n";
    assert!(error_in(&[("a.blast", shop), ("b.blast", class)]).contains("a class does its own work"));
    let function = "function open\n    run Pay\n";
    assert!(
        error_in(&[("a.blast", shop), ("b.blast", function)])
            .contains("`run` works in an answer, an action or `when announced`")
    );
}

#[test]
fn event_rules() {
    let post = "answer post \"/x\"\n    run Pay with 1\n";
    let with = |text: &str| acting(&format!("{post}{text}"));
    assert!(with("when announced Piad news\n    print 1\n").contains("did you mean `Paid`?"));
    assert!(with("when announced Item news\n    print 1\n").contains("Item is a type, not an event"));
    assert!(
        with("action Tell\n    announce new Item with id 1, name \"a\"\n")
            .contains("Item is a type, not an event")
    );
    assert!(
        with("when announced Paid news\n    announce new Paid with amount 1\n").contains("never end")
    );
    // Also when it goes through an action or a function.
    assert!(with("when announced Paid news\n    again\nfunction again\n    run Pay with 1\n").contains("never end"));
    assert!(with("before every action\n    run Pay with 1\n").contains("never end"));
}

#[test]
fn live_rules() {
    let live = |text: &str| acting(&format!("answer listen \"/live\"\n{text}"));
    let block = "    when announced Paid news\n        send amount of news\n";
    live(&format!("sends: Text\n{block}"));
    live(block);
    live("sends: Number\n    print 1\n");
    live(&format!("returns: Number\nsends: Number\n{block}"));
    assert!(live(&format!("input: Item item\nsends: Number\n{block}")).contains("does not fit in an address"));
    live("sends: Number\n    when announced Paid news\n        return 1\n");
    live("sends: Number\n    when announced Paid news\n        fail \"no\"\n");
    assert!(acting("answer post \"/x\"\n    send 1\n").contains("`send` only works in `answer listen`"));
    // For the browser, `load` and `listen` are the same question.
    assert!(
        live(&format!("sends: Number\n{block}answer load \"/live\"\nreturns: Number\n    return 1\n"))
            .contains("answers this address already")
    );
}

#[test]
fn new_from_rules() {
    let from = |fields: &str, line: &str| {
        error(&format!("type Item\n    Id id\n    Text name\ntype Sent\n{fields}Sent sent = new Sent with name {line}\n"))
    };
    let text = "    Text name\n";
    assert!(from(text, "\"a\"\nItem item = new Item from sent").contains("id"));
    assert!(from(text, "\"a\"\nItem item = new Item from sent with id 1, name \"b\"").contains("nothing to copy"));
    assert!(from(text, "\"a\"\nItem item = new Item from 5 with id 1").contains("no fields to copy"));
    assert!(
        from("    Number name\n", "1\nItem item = new Item from sent with id 1")
            .contains("give it yourself: `with name ...`")
    );
    from("    optional Text name\n", "\"a\"\nItem item = new Item from sent with id 1");
}

/// Half a program, as it is while you type: no crash, and an error.
#[test]
fn half_typed() {
    let source = "server Shop\nevent Paid\n    Number amount\nbefore every action\n    print action\n\
        action Pay\ninput: Number amount\n    announce new Paid with amount amount\n\
        when announced Paid news\n    print amount of news\n\
        answer listen \"/live\"\nsends: Number\n    when announced Paid news\n        send amount of news\n\
        answer post \"/x\"\n    run Pay with 1\n";
    assert_eq!(analyze(files(&[("app.blast", source)])).error, None);
    for end in 0..source.len() {
        analyze(files(&[("app.blast", &source[..end])]));
        // One letter is missing.
        analyze(files(&[("app.blast", &format!("{}{}", &source[..end], &source[end + 1..]))]));
    }
}

/// Actions, hooks, events and services together, in a server that runs.
#[test]
fn actions_and_events_work_together() {
    let files = files(&[
        (
            "app.blast",
            r#"server Shop
List of Text log = empty list
Boolean closed = false
one per request: Basket with total 0

type Item
    Text name
    optional Number price
    Boolean sold

type Wish
    Text name
    Number price

event Added
    Item item

event Full
    Number total

before every action
can fail
    if closed is true
        fail "closed, so no {action}"
    add "before {action}" to log

after every action
    add "after {action}" to log

// It shares the basket with the answer that runs it
action Add
input: Wish wish
uses: Basket basket
returns: Number
    Item item = new Item from wish with sold false
    announce new Added with item item
    return in basket more with price of wish

action Close
    set closed to true

when announced Added news
uses: Basket basket
    add "added {name of item of news}" to log
    Number now = in basket more with 100
    announce new Full with total now

when announced Full news
    add "full {total of news}" to log

function twice
input: Wish wish
returns: Number
can fail
    Number one = run Add with wish
    Number two = run Add with wish
    return one + two

answer post "/twice"
input: Wish wish
returns: Number
can fail
    return twice with wish

answer post "/close"
can fail
    run Close

answer load "/log"
returns: List of Text
    return log

answer listen "/live/{least}"
input: Number least
uses: Basket basket
sends: Number
can fail
    if least is less than 0
        fail "too low"
    Number start = in basket more with least
    send start
    when announced Full news
        // The basket of this listener, not of who announced it
        Number mine = in basket more with 1
        if total of news is at least least
            send total of news
            send mine
"#,
        ),
        (
            "basket.blast",
            "class Basket\ninput: Number total\nkeep: total\nfunction more\ninput: Number by\nreturns: Number\n    set total to total + by\n    return total\n",
        ),
    ]);
    let server = Running::start("actions", &files);
    let mut all = server.listen("/live/5");
    let mut high = server.listen("/live/150");
    assert_eq!((all.next(), high.next()), ("5".into(), "150".into()));
    let wish = r#"{"name":"pen","price":2}"#;
    // 100 + 2, and 102 + 100 + 2.
    assert_eq!(server.ask("POST", "/twice", wish), "200 306");
    assert_eq!([all.next(), all.next(), all.next(), all.next()], ["100", "6", "202", "7"]);
    assert_eq!([high.next(), high.next()], ["202", "152"]);
    let once = |full| format!(r#""before Add","added pen","full {full}","after Add""#);
    assert_eq!(server.ask("GET", "/log", ""), format!("200 [{},{}]", once(100), once(202)));
    assert_eq!(server.ask("POST", "/close", ""), "204 ");
    assert_eq!(server.ask("POST", "/twice", wish), r#"400 {"error":"closed, so no Add"}"#);
    assert_eq!(server.ask("GET", "/live/-1", ""), r#"400 {"error":"too low"}"#);
}

#[test]
fn what_an_action_is() {
    let seen = analyze(files(&[
        ("app.blast", "server Shop\nanswer post \"/x\"\n    run Pay with 1\n"),
        (
            "b.blast",
            "// Money came in\nevent Paid\n    Number amount\n// Takes money\naction Pay\ninput: Number amount\n    announce new Paid with amount amount\nwhen announced Paid news\n    print amount of news\n",
        ),
    ]));
    assert_eq!(seen.error, None);
    let pay = seen.hover(0, 3, 9).unwrap();
    assert_eq!((pay.code.as_str(), pay.comment.as_str()), ("action Pay\ninput: Number amount", "Takes money"));
    assert_eq!(seen.definition(0, 3, 9).unwrap().line, 5);
    let paid = seen.hover(1, 8, 16).unwrap();
    assert_eq!((paid.code.as_str(), paid.comment.as_str()), ("event Paid\n    Number amount", "Money came in"));
    assert_eq!(seen.hover(1, 9, 21).unwrap().code, "Paid news");
}
