//! `at the same time`: lines that do not wait for each other.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use common::{Running, error_in, files, run};

const SETTINGS: &str = "environments: dev

settings Far
    Text url = \"http://127.0.0.1:1\"
";

const REST: &str = "database Data
    List of Note notes

type Note
    Id id
    Text text

action Keep
input: Text text
uses: Data, Words words
returns: Number
can fail
    Text word = in words say with 1, text
    add new Note with text word to notes
    if text is \"bad\"
        fail \"bad note\"
    return count of notes

api Words
uses: Far far
address: url of far

function say
input: Number wait, Text word
returns: Text
    load \"/{wait}/{word}\"
";

const BOTH: &str = "class Both
input: Text between
uses: Words words
keep: between

function pair
input: Text a, Text b
returns: Text
can fail
    at the same time
        Text first = in words say with 300, a
        Text second = in words say with 300, b
    return \"{first}{between}{second}\"
";

const APP: &str = "server Demo

before every action
    print action

one per request: Both with between \"+\"

Number visits = 0

answer post \"/visit\"
returns: Number
    set visits to visits + 1
    return visits

answer load \"/two\"
input: Text a, Text b, Number wait
uses: Far far, Words words
returns: Text
can fail
    Text start = \"{visits}:\"
    at the same time
        Text first = load \"{url of far}/{wait}/{a}\"
            if it fails
                fail \"no first\"
        Text second = in words say with 300, b
            if it fails
                if b is \"none\"
                    return \"{start} only one\"
                fail
        post a to \"{url of far}/300/seen\"
    return \"{start} {first} {second}\"

answer load \"/passes\"
input: Text a
uses: Words words
returns: Text
can fail
    at the same time
        Text first = in words say with 3000, \"x\"
        Text second = in words say with 10, a
    return \"{first} {second}\"

answer load \"/tries\"
input: Text a
uses: Words words
returns: List of Text
    List of Text all = empty list
    List of Text both = list a, \"b\"
    for each Text word in both
        try
            at the same time
                Text first = in words say with 100, word
                Text second = in words say with 100, \"c\"
            add \"{first}{second}\" to all
        if it fails
            add error to all
    return all

answer load \"/inside\"
input: Text a
uses: Words words
returns: Text
can fail
    at the same time
        Text first = in words say with 10, a
            if it fails
                at the same time
                    Text x = in words say with 200, \"x\"
                    Text y = in words say with 200, \"y\"
                return \"{x}{y}\"
        Text second = in words say with 100, \"c\"
    return \"{first}{second}\"

answer load \"/classes\"
uses: Both both
returns: Text
can fail
    at the same time
        Text one = in both pair with \"a\", \"b\"
        Text two = in both pair with \"c\", \"d\"
    return \"{one} {two}\"

answer post \"/keep\"
input: Text text
uses: Data
returns: Number
can fail
    add new Note with text \"start\" to notes
    at the same time
        Number one = run Keep with \"one\"
        Number two = run Keep with text
    return count of notes

answer load \"/notes\"
uses: Data
returns: List of Text
    List of Text all =
        from notes
        sort by text, a to z
        select text
    return all
";

/// The other server: `/300/tea` gives \"tea\" after 300 milliseconds.
fn far() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            std::thread::spawn(move || {
                let mut stream = BufReader::new(stream.unwrap());
                loop {
                    let (mut first, mut line) = (String::new(), String::new());
                    let mut length = 0;
                    if stream.read_line(&mut first).unwrap_or(0) == 0 {
                        return;
                    }
                    while stream.read_line(&mut line).unwrap_or(0) > 2 {
                        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                            length = n.trim().parse().unwrap();
                        }
                        line.clear();
                    }
                    std::io::copy(&mut std::io::Read::take(&mut stream, length), &mut std::io::sink()).unwrap();
                    let mut parts = first.split([' ', '/']).skip(2);
                    let wait = parts.next().unwrap().parse().unwrap();
                    let word = parts.next().unwrap();
                    std::thread::sleep(Duration::from_millis(wait));
                    let status = if word == "none" { 404 } else { 200 };
                    let reply = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n\"{word}\"", word.len() + 2);
                    if stream.get_mut().write_all(reply.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    address
}

#[test]
fn lines_wait_at_the_same_time() {
    let exe = Running::build("together", &files(&[("app.blast", APP), ("rest.blast", REST), ("both.blast", BOTH), ("app.settings", SETTINGS)]));
    let data = std::env::temp_dir().join("blast-server-test-together/data");
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    let server = Running::launch_with(&exe, &data, &[("Far__url", &far())]);
    // What it gives, and that it takes less than this many milliseconds.
    let quick = |path: &str, most: u64| {
        let begin = Instant::now();
        let reply = server.ask("GET", path, "");
        assert!(begin.elapsed() < Duration::from_millis(most), "{path}: {:?}", begin.elapsed());
        reply
    };

    // Three that each take 300 milliseconds.
    assert_eq!(quick("/two?a=tea&b=milk&wait=300", 800), "200 \"0: tea milk\"");
    // When one leaves, the others stop.
    assert_eq!(quick("/two?a=none&b=milk&wait=10", 250), "400 {\"error\":\"no first\"}");
    assert_eq!(quick("/two?a=tea&b=none&wait=3000", 1500), "200 \"0: only one\"");
    assert_eq!(quick("/passes?a=none", 1500), "400 {\"error\":\"Words answers 404\"}");
    assert_eq!(quick("/tries?a=none", 2000), "200 [\"Words answers 404\",\"bc\"]");
    assert_eq!(quick("/inside?a=a", 1000), "200 \"ac\"");
    assert_eq!(quick("/inside?a=none", 1000), "200 \"xy\"");
    assert_eq!(quick("/classes", 900), "200 \"a+b c+d\"");

    // Every line stores on its own.
    assert_eq!(server.ask("POST", "/keep", "\"two\""), "200 3");
    assert_eq!(server.ask("POST", "/keep", "\"bad\""), "400 {\"error\":\"bad note\"}");
    let notes = server.ask("GET", "/notes", "");
    assert!(notes.starts_with("200 [\"one\",") && !notes.contains("bad") && notes.matches("start").count() == 2, "{notes}");

    // Many visitors, and others go on.
    std::thread::scope(|s| {
        let all: Vec<_> = (0..60).map(|_| s.spawn(|| server.ask("GET", "/two?a=tea&b=milk&wait=300", ""))).collect();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(server.ask("POST", "/visit", ""), "200 1");
        for one in all {
            let reply = one.join().unwrap();
            assert!(reply.ends_with(": tea milk\""), "{reply}");
        }
    });
}

#[test]
fn a_test_does_them_in_order() {
    let more = "action Both
uses: Words words
returns: Text
can fail
    at the same time
        Text a = in words say with 1, \"a\"
        Text b = in words say with 2, \"b\"
    return \"{a}{b}\"

test \"both\"
    arrange
        fake Words words
            say gives \"x\"
    act
        Text both = run Both
    assert
        both is \"xx\"
        say of words ran 2 times

test \"closed\"
    arrange
        fake Words words
            say fails with \"closed\"
    act
        run Both
    assert
        it fails with \"closed\"
        say of words ran once
";
        let (out, code) = run("together-tests", &[("app.blast", "server Demo\n\nanswer load \"/x\"\nreturns: Number\n    return 1\n"), ("rest.blast", REST), ("both.blast", more), ("app.settings", SETTINGS)]);

    assert_eq!(code, 0, "{out}");
    assert!(out.contains("2 tests"), "{out}");
}

/// What the compiler says about these lines in an answer.
fn wrong(lines: &str) -> String {
    let cart = "class Cart
input: Number size
keep: size

function grow
returns: Number
    set size to size + 1
    return size
";
    let shop = "class Shop
uses: Cart cart

function buy
returns: Number
    return in cart grow
";
    let body: String = lines.lines().map(|l| format!("    {l}\n")).collect();
    let app = format!(
        "server Demo

one per request: Cart with size 0
one per request: Shop

Number visits = 0

function more
    set visits to visits + 1

answer load \"/x\"
uses: Words words, Cart cart, Shop shop
returns: Text
can fail
    Number total = 0
{body}    return \"x\"
"
    );
        error_in(&[("app.blast", &app), ("cart.blast", cart), ("shop.blast", shop), ("rest.blast", REST), ("app.settings", SETTINGS)])
}

#[test]
fn clear_errors() {
    let block = |line: &str| wrong(&format!("at the same time\n    Text a = in words say with 1, \"a\"\n{line}"));
    for (line, expected) in [
        ("", "there is only one line in this block"),
        ("    print \"x\"", "this line does not fit in `at the same time`"),
        ("    Text b = in words say with 1, a", "`a` is not there yet: these lines do not wait for each other"),
        ("    Text a = in words say with 1, \"b\"", "`a` exists already"),
        ("    Text b = in words say with 1, \"b\"\n        if it fails\n            set total to 1\n            fail", "`total` cannot change here"),
        ("    Number b = in cart grow", "this line uses `grow` of Cart, which changes what it keeps"),
        ("    Number b = in shop buy", "this line uses `grow` of Cart, which changes what it keeps"),
        ("    more", "asks another server"),
    ] {
        let error = block(line);
        assert!(error.contains(expected), "{line}\n{error}");
    }
    let error = wrong("at the time\n    more\n    more");
    assert!(error.contains("write `at the same time`"), "{error}");
    let error = common::error("at the same time\n    Number a = 1\n    Number b = 2\n");
    assert!(error.contains("only a server can use `at the same time`"), "{error}");
}
