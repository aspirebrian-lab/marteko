use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use super::*;
use crate::FieldInfo;

type Seen = Arc<Mutex<Vec<String>>>;

/// Another server. Every connection stays open. Keeps what was asked.
fn other(answer: impl Fn(&str, usize) -> String + Send + Sync + 'static) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let seen = Seen::default();
    let (log, answer) = (seen.clone(), Arc::new(answer));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (log, answer) = (log.clone(), answer.clone());
            std::thread::spawn(move || {
                let mut stream = BufReader::new(stream.unwrap());
                loop {
                    let mut head = String::new();
                    while !head.ends_with("\r\n\r\n") {
                        if stream.read_line(&mut head).unwrap_or(0) == 0 {
                            return;
                        }
                    }
                    let lower = head.to_lowercase();
                    let length = lower.split("content-length: ").nth(1);
                    let length = length.and_then(|l| l.lines().next()?.parse().ok());
                    let mut body = vec![0; length.unwrap_or(0)];
                    stream.read_exact(&mut body).unwrap();
                    head.push_str(&String::from_utf8(body).unwrap());
                    let count = {
                        let mut log = log.lock().unwrap();
                        log.push(head.clone());
                        log.len()
                    };
                    let reply = answer(&head, count);
                    let _ = stream.get_mut().write_all(reply.as_bytes());
                }
            });
        }
    });
    (address, seen)
}

fn reply(status: u16, headers: &str, body: &str) -> String {
    format!("HTTP/1.1 {status} X\r\n{headers}Content-Length: {}\r\n\r\n{body}", body.len())
}

fn json(status: u16, body: &str) -> String {
    reply(status, "Content-Type: application/json\r\n", body)
}

fn call(method: &'static str, base: &str, path: &str) -> Call<'static> {
    Call {
        name: "Shop",
        method,
        base: base.into(),
        path: path.into(),
        headers: Vec::new(),
        body: None,
        seconds: 5,
    }
}

fn number(call: Call) -> Result<i64, String> {
    call.ask(&Schema::Number, &[])
}

#[test]
fn asks_and_sends() {
    let (address, seen) = other(|head, _| match head {
        h if h.starts_with("DELETE") => reply(204, "", ""),
        h if h.starts_with("GET /text") => reply(200, "Content-Type: text/plain\r\n", "hi"),
        _ => json(200, "7"),
    });

    assert_eq!(number(call("GET", &format!("{address}/v1/"), "/items?x=1")), Ok(7));
    let mut post = call("POST", &address, "/items");
    post.headers = vec![("Authorization", "Bearer k1".into())];
    post.body = Some("{\"a\":1}".into());
    assert_eq!(number(post), Ok(7));
    assert_eq!(call("DELETE", &address, "/items/1").tell(), Ok(()));
    assert_eq!(call("GET", &address, "/text").ask(&Schema::Text, &[]), Ok("hi".to_string()));
    let empty = number(call("DELETE", &address, "/items/1"));
    assert_eq!(empty.unwrap_err(), "Shop gives nothing back, and a Number (a whole number) is needed");

    let seen = seen.lock().unwrap();
    assert!(seen[0].starts_with("GET /v1/items?x=1 HTTP/1.1"), "{}", seen[0]);
    assert!(seen[0].to_lowercase().contains("user-agent: blast"), "{}", seen[0]);
    let post = seen[1].to_lowercase();
    assert!(post.contains("authorization: bearer k1"), "{post}");
    assert!(post.contains("content-type: application/json"), "{post}");
    assert!(post.ends_with("{\"a\":1}"), "{post}");
}

#[test]
fn only_load_tries_again() {
    let (address, seen) = other(|head, count| match head {
        h if h.starts_with("POST") => json(503, ""),
        h if h.starts_with("GET /never") => json(500, r#"{"error":{"message":"oops"}}"#),
        h if h.starts_with("GET /no") => json(404, ""),
        _ if count < 3 => json(503, ""),
        _ => json(200, "7"),
    });
    let asked = || std::mem::take(&mut *seen.lock().unwrap()).len();

    assert_eq!(number(call("GET", &address, "/later")), Ok(7));
    assert_eq!(asked(), 3);
    // What the other one says is not for a visitor.
    assert_eq!(number(call("GET", &address, "/never")).unwrap_err(), "Shop answers 500");
    assert_eq!(asked(), 3);
    assert_eq!(number(call("GET", &address, "/no")).unwrap_err(), "Shop answers 404");
    assert_eq!(asked(), 1);
    assert_eq!(number(call("POST", &address, "/pay")).unwrap_err(), "Shop answers 503");
    assert_eq!(asked(), 1);
}

#[test]
fn it_never_takes_too_long() {
    let (address, _) = other(|_, _| {
        std::thread::sleep(Duration::from_secs(4));
        json(200, "7")
    });
    let begin = Instant::now();

    let slow = number(Call { seconds: 1, ..call("GET", &address, "/") });

    assert_eq!(slow.unwrap_err(), "Shop takes longer than 1 second");
    assert!(begin.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_key_stays_here() {
    let (elsewhere, seen_there) = other(|_, _| json(200, "7"));
    let to = format!("Location: {elsewhere}/new\r\n");
    let (address, _) = other(move |_, _| reply(302, &to, ""));

    let mut with_key = call("GET", &address, "/");
    with_key.headers = vec![("X-Key", "k1".into())];
    assert_eq!(number(with_key).unwrap_err(), "Shop answers 302");
    assert_eq!(number(call("POST", &address, "/")).unwrap_err(), "Shop answers 302");
    assert!(seen_there.lock().unwrap().is_empty());
    // Without a key it just goes there.
    assert_eq!(number(call("GET", &address, "/")), Ok(7));
}

#[test]
fn what_comes_back_is_checked() {
    let (address, _) = other(|head, _| match head {
        h if h.starts_with("GET /html") => reply(200, "Content-Type: text/html\r\n", "<html>"),
        _ => json(200, r#"{"title":"Tea","price":"free"}"#),
    });
    let field = |name, schema| FieldInfo { name, about: "", optional: false, schema, rules: vec![] };
    let fields = vec![field("title", Schema::Text), field("price", Schema::Decimal)];
    let types = [TypeInfo { name: "Item", about: "", fields }];
    let ask = |path| call("GET", &address, path).ask::<String>(&Schema::Type("Item"), &types).unwrap_err();

    assert_eq!(ask("/"), "Shop gives something else than expected: `price` must be a Decimal (a number)");
    assert!(ask("/html").starts_with("Shop gives something that is not JSON: "), "{}", ask("/html"));
}

#[test]
fn what_is_wrong_is_clear_and_has_no_address() {
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let wrong = |base: &str, path: &str| {
        number(Call { name: "", ..call("POST", base, path) }).unwrap_err()
    };
    assert_eq!(wrong(&format!("http://me:pw@{closed}"), "/?key=k1"), format!("cannot reach {closed}: connection refused"));
    assert_eq!(wrong("http://nobody.invalid", "/?key=k1"), "cannot reach nobody.invalid: is its address right?");
    assert_eq!(wrong("shop.com", "/?key=k1"), "the address of the other server does not start with https:// or http://");
    let mut bad = call("GET", &format!("http://{closed}"), "/");
    bad.headers = vec![("X-Key", "k1\r\nX-Other: 1".into())];
    assert_eq!(number(bad).unwrap_err(), "the address or a header for Shop is not right");
}

#[test]
fn a_value_stays_one_part_of_the_address() {
    assert_eq!(part(12), "12");
    assert_eq!(part("a/b?c=é %"), "a%2Fb%3Fc%3D%C3%A9%20%25");
    assert_eq!(query(""), "");
    for wrong in ["", ".", ".."] {
        let path = format!("/users/{}", part(wrong));
        let said = number(call("DELETE", "http://127.0.0.1:1", &path)).unwrap_err();
        assert_eq!(said, "a part of the address for Shop is empty or `..`");
    }
}

#[test]
fn connections_stay_open_for_the_next_call() {
    let ports = Arc::new(Mutex::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let count = ports.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            *count.lock().unwrap() += 1;
            std::thread::spawn(move || {
                let mut stream = BufReader::new(stream.unwrap());
                let mut line = String::new();
                while stream.read_line(&mut line).unwrap_or(0) > 0 {
                    if line == "\r\n" {
                        let _ = stream.get_mut().write_all(json(200, "7").as_bytes());
                    }
                    line.clear();
                }
            });
        }
    });

    for _ in 0..20 {
        assert_eq!(number(call("GET", &address, "/")), Ok(7));
    }

    assert_eq!(*ports.lock().unwrap(), 1);
}

#[test]
fn another_server_may_take_a_moment() {
    let (address, _) = other(|_, _| {
        std::thread::sleep(Duration::from_millis(50));
        json(200, "7")
    });

    for _ in 0..3 {
        assert_eq!(number(call("GET", &address, "/")), Ok(7));
    }
}

#[test]
fn a_lot_of_data() {
    let large = "x".repeat(3_000_000);
    let text = format!("\"{large}\"");
    let (address, seen) = other(move |_, _| json(200, &text));

    let post = Call { body: Some(format!("\"{large}\"")), ..call("POST", &address, "/") };

    assert_eq!(post.ask::<String>(&Schema::Text, &[]).unwrap().len(), 3_000_000);
    assert!(seen.lock().unwrap()[0].len() > 3_000_000);
}
