use std::io::{Read, Write};
use std::net::TcpListener;

use super::*;

/// Another server: for every connection, these replies to the questions on it. Then it
/// closes. Gives its address, and what was asked.
fn other(replies: Vec<Vec<&'static str>>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for replies in replies {
            let mut stream = listener.accept().unwrap().0;
            for reply in replies {
                let mut asked = Vec::new();
                while !asked.ends_with(b"\r\n\r\n") {
                    let mut one = [0];
                    if stream.read(&mut one).unwrap_or(0) == 0 {
                        break;
                    }
                    asked.push(one[0]);
                }
                lock(&log).push(String::from_utf8(asked).unwrap());
                // In small pieces, so nothing comes as a whole.
                for piece in reply.as_bytes().chunks(7) {
                    let _ = stream.write_all(piece);
                }
            }
        }
    });
    (address, seen)
}

fn ask<'a>(method: &'a str, url: &'a str) -> Ask<'a> {
    let far = Duration::from_secs(5);
    Ask { method, url, headers: vec![], body: None, until: Instant::now() + far, patience: far, redirects: 5, most: MAX_REPLY, far: true }
}

fn text(url: &str) -> Result<String, String> {
    ask("GET", url).run().map(|c| c.text().into_owned()).map_err(|e| e.to_string())
}

#[test]
fn addresses() {
    let a = Address::read("https://me:p%40w@api.shop.com:8443/items?x=1#top").unwrap();
    assert_eq!((a.https, a.host, a.port, &*a.target), (true, "api.shop.com", 8443, "/items?x=1"));
    assert_eq!((a.server, a.named), ("https://me:p%40w@api.shop.com:8443", "api.shop.com:8443"));
    assert_eq!(basic(a.login.unwrap()), format!("Basic {}", base64(b"me:p@w")));
    let a = Address::read("http://[::1]:81?x=é").unwrap();
    assert_eq!((a.host, a.port, a.named, &*a.target), ("::1", 81, "[::1]:81", "/?x=%C3%A9"));
    assert_eq!(Address::read("http://shop.com").unwrap().port, 80);
    for wrong in [
        "shop.com", "ftp://shop.com", "http://", "http://:80/", "http://a b/", "http://a/b c", "http://a/\r\nX: 1",
        "http://a:x/", "http://a:+80/", "http://a:99999/", "http://[::1/", "http://[::1]x/", "http://a\r\nX/", "http://é/",
    ] {
        assert!(Address::read(wrong).is_none(), "{wrong}");
    }
}

#[test]
fn to_another_address() {
    let from = |to| follow("https://me:pw@a.com/x/y?z=1", to);
    assert_eq!(from("https://b.com/").as_deref(), Some("https://b.com/"));
    // The login stays behind.
    assert_eq!(from("/q").as_deref(), Some("https://a.com/q"));
    assert_eq!(from("q?r").as_deref(), Some("https://a.com/x/q?r"));
    assert_eq!(from("?r").as_deref(), Some("https://a.com/x/y?r"));
    assert_eq!(from("//b.com/q").as_deref(), Some("https://b.com/q"));
    for wrong in ["http://a.com/", "mailto:a@b.com", ""] {
        assert_eq!(from(wrong), None, "{wrong}");
    }
}

#[test]
fn signs_for_a_login() {
    let all = ["", "f", "fo", "foo", "foob"].map(|t| base64(t.as_bytes()));
    assert_eq!(all, ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]);
}

#[test]
fn which_proxy() {
    let with = |names: &'static [(&str, &str)], url: &str| {
        let outside = |name: &str| names.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string());
        proxy(&Address::read(url).unwrap(), outside)
    };
    const NAMES: &[(&str, &str)] =
        &[("HTTPS_PROXY", "proxy:8080"), ("no_proxy", "localhost, .corp.com,*.b.com")];
    assert_eq!(with(NAMES, "https://a.com").as_deref(), Some("http://proxy:8080"));
    assert_eq!(with(NAMES, "http://a.com"), None);
    for direct in ["https://localhost", "https://x.corp.com", "https://corp.com", "https://x.B.com"] {
        assert_eq!(with(NAMES, direct), None, "{direct}");
    }
    assert!(with(NAMES, "https://notcorp.com").is_some());
    assert_eq!(with(&[("ALL_PROXY", "http://p")], "http://a.com").as_deref(), Some("http://p"));
    assert_eq!(with(&[("ALL_PROXY", "http://p"), ("NO_PROXY", "*")], "http://a.com"), None);
}

#[test]
fn every_kind_of_reply() {
    let (address, seen) = other(vec![vec![
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi",
        "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3;x=1\r\nabc\r\nA\r\n0123456789\r\n0\r\nX: 1\r\n\r\n",
        "HTTP/1.1 204 No Content\r\n\r\n",
        "HTTP/1.1 200 OK\r\n\r\nuntil the end",
    ]]);
    let url = format!("http://{address}/a");

    // All over one connection: the server only takes one.
    assert_eq!(text(&url).as_deref(), Ok("hi"));
    assert_eq!(text(&url).as_deref(), Ok("abc0123456789"));
    assert_eq!(text(&url).as_deref(), Ok(""));
    assert_eq!(text(&url).as_deref(), Ok("until the end"));

    let first = format!("GET /a HTTP/1.1\r\nHost: {address}\r\nUser-Agent: Marteko\r\nAccept: application/json, */*;q=0.5\r\n\r\n");
    assert_eq!(lock(&seen)[0], first);
}

#[test]
fn a_reply_that_is_wrong() {
    let wrong = [
        ("hello\r\n\r\n", "the reply is not HTTP/1.1"),
        ("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\nabc", "Content-Length of the reply is not right"),
        ("HTTP/1.1 200 OK\r\nContent-Length: +2\r\n\r\nab", "Content-Length of the reply is not right"),
        ("HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n", "it gives more than 16 MB back"),
        ("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nab", "unexpected end of file"),
        ("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n-1\r\n", "a piece of the reply has no good length"),
        ("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\r\n", "a piece of the reply has no good length"),
        ("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nabc\r\n", "a piece of the reply has another length"),
        ("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFFFFFFFFFF\r\n", "it gives more than 16 MB back"),
    ];
    for (reply, why) in wrong {
        let (address, _) = other(vec![vec![reply]]);
        assert_eq!(text(&format!("http://{address}/")).unwrap_err(), why, "{reply}");
    }
}

#[test]
fn a_connection_that_closed() {
    const ONE: &str = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n1";
    let (address, seen) = other(vec![vec![ONE], vec![ONE], vec![ONE], vec![ONE]]);
    let url = format!("http://{address}/");
    let wait = || std::thread::sleep(Duration::from_millis(50));

    // The other side closes after every reply, and nobody notices.
    assert_eq!(text(&url).as_deref(), Ok("1"));
    wait();
    assert_eq!(text(&url).as_deref(), Ok("1"));
    wait();
    assert_eq!(ask("POST", &url).run().unwrap().text(), "1");

    assert_eq!(lock(&seen).len(), 3);
}

#[test]
fn only_one_reply_to_a_question() {
    // The second one is not for the next question.
    const TWO: &str = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n1HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nevil";
    const BOTH: &str = "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n2\r\n0\r\n\r\n";
    const LAST: &str = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n3";
    let (address, _) = other(vec![vec![TWO], vec![BOTH], vec![LAST]]);
    let url = format!("http://{address}/");

    for expected in ["1", "2", "3"] {
        assert_eq!(text(&url).as_deref(), Ok(expected));
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn through_a_proxy() {
    const ONE: &str = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n1";
    let (address, seen) = other(vec![vec![ONE], vec!["HTTP/1.1 407 No\r\n\r\n"]]);
    let until = Instant::now() + Duration::from_secs(5);
    let proxy = format!("http://me:pw@{address}");

    let plain = Address::read("http://shop.com/a?b=1").unwrap();
    let mut line = Line::through(&plain, &proxy, until).unwrap();
    assert_eq!(ask("GET", "").ask(&mut line, &plain).unwrap().0.text(), "1");
    let safe = Address::read("https://shop.com/a").unwrap();
    let no = Line::through(&safe, &proxy, until).err().unwrap();

    assert_eq!(no.to_string(), "the proxy answers 407");
    let login = "Proxy-Authorization: Basic bWU6cHc=\r\n";
    let seen = lock(&seen);
    assert!(seen[0].starts_with(&format!("GET http://shop.com/a?b=1 HTTP/1.1\r\n{login}Host: shop.com\r\n")), "{}", seen[0]);
    assert_eq!(seen[1], format!("CONNECT shop.com:443 HTTP/1.1\r\nHost: shop.com:443\r\n{login}\r\n"));
}

#[test]
fn headers_of_your_own() {
    let (address, seen) = other(vec![vec!["HTTP/1.1 204 X\r\n\r\n"]]);
    let url = format!("http://me:pw@{address}/");
    let with = |headers| Ask { headers, ..ask("PUT", &url) };

    for wrong in [("X-A", "1\r\nX-B: 2"), ("X A", "1"), ("", "1"), ("Content-Length", "5"), ("X-A", "\0")] {
        assert!(matches!(with(vec![wrong]).run(), Err(Problem::Header)), "{wrong:?}");
    }
    with(vec![("accept", "text/plain"), ("X-A", "é")]).run().unwrap();

    let asked = &lock(&seen)[0];
    assert!(asked.contains("accept: text/plain\r\nX-A: é\r\nAuthorization: Basic bWU6cHc=\r\nContent-Length: 0\r\n"), "{asked}");
    assert!(!asked.contains("Accept:"), "{asked}");
}
