use crate::http::{Arriving, Step, decode};
use crate::*;

#[derive(Default)]
struct Counter {
    total: i64,
    lines: Lines<(i64,)>,
}

fn number(name: &'static str, from: Source) -> Input {
    Input {
        name,
        from,
        schema: Schema::Number,
    }
}

fn app() -> App<Counter> {
    let route = |kind, path, inputs, run: Run<Counter>| Route {
        kind,
        path,
        about: "",
        can_fail: false,
        inputs,
        returns: Some(Schema::Number),
        needs: None,
        at_most: None,
        run,
    };
    let field = |name, optional, schema| FieldInfo {
        name,
        about: "",
        optional,
        schema,
        rules: Vec::new(),
    };
    let order = Input {
        name: "order",
        from: Source::Body,
        schema: Schema::Type("Order"),
    };
    let server = Server {
        name: "Test",
        about: "",
        routes: vec![
            route(Kind::Load, "/n/{n}", vec![number("n", Source::Path)], |_, g| {
                reply(&g.get::<i64>("n")?)
            }),
            route(Kind::Load, "/n/special", vec![], |_, _| reply(&-1i64)),
            route(Kind::Load, "/q", vec![number("n", Source::Query)], |_, g| {
                reply(&g.get::<i64>("n")?)
            }),
            route(Kind::Load, "/total", vec![], |kept, _| reply(&kept.read().total)),
            route(Kind::Post, "/total", vec![], |kept, _| {
                kept.change().total += 1;
                Ok(Reply::Nothing)
            }),
            route(Kind::Post, "/order", vec![order], |_, g| reply(&g.get::<Json>("order")?)),
            route(Kind::Listen, "/live/{n}", vec![number("n", Source::Path)], |kept, g| {
                let (me, open) = kept.read().lines.join((g.get("n")?,));
                if me.who.0 < 0 {
                    Err("not below zero".to_string())?;
                }
                me.line.send(&me.who.0);
                Ok(Reply::Live(open))
            }),
            route(Kind::Post, "/fail", vec![], |_, _| Err("no <luck>".to_string())?),
        ],
        jobs: Vec::new(),
        types: vec![
            TypeInfo {
                name: "Order",
                about: "",
                fields: vec![
                    field("id", false, Schema::Id),
                    field("note", true, Schema::Text),
                    field("lines", false, Schema::List(Box::new(Schema::Type("Line")))),
                ],
            },
            TypeInfo {
                name: "Line",
                about: "",
                fields: vec![field("price", false, Schema::Decimal)],
            },
        ],
    };
    App::new(server, Counter::default(), true)
}

fn ask(app: &App<Counter>, method: &str, target: &str, body: &str) -> String {
    let r = app.respond(&Request::new(method, target, body));
    format!("{} {}", r.status, String::from_utf8_lossy(&r.body))
}

#[test]
fn finding_the_answer() {
    let app = app();
    let get = |target| ask(&app, "GET", target, "");
    assert_eq!(get("/n/5"), "200 5");
    assert_eq!(get("/n/-5?x=1"), "200 -5");
    // A fixed address goes before one with an input.
    assert_eq!(get("/n/special"), "200 -1");
    assert_eq!(
        get("/n/five"),
        r#"400 {"error":"`n` in the address must be a Number (a whole number)"}"#
    );
    for wrong in ["/n/1.5", "/n/inf", "/n/99999999999999999999", "/n/%FF"] {
        assert!(get(wrong).starts_with("400"), "{wrong}");
    }
    for nowhere in ["/", "", "/n", "/n/", "/n/5/6", "//n/5", "/N/5"] {
        assert!(get(nowhere).starts_with("404"), "{nowhere}");
    }
    assert_eq!(get("/q?a=b&n=7"), "200 7");
    assert_eq!(
        get("/q"),
        r#"400 {"error":"`n` is missing: add ?n=... to the address"}"#
    );
    assert!(get("/order").starts_with("405"));
    assert!(ask(&app, "DELETE", "/total", "").starts_with("405"));
    assert!(ask(&app, "POST", "/n/5", "").starts_with("405"));
}

#[test]
fn keeping_and_failing() {
    let app = app();
    assert_eq!(ask(&app, "POST", "/total", ""), "204 ");
    assert_eq!(ask(&app, "POST", "/total", ""), "204 ");
    assert_eq!(ask(&app, "GET", "/total", ""), "200 2");
    assert_eq!(
        ask(&app, "POST", "/fail", ""),
        "400 {\"error\":\"no \\u003cluck>\"}"
    );
}

/// Everything that waits: "1, 10"
fn news(open: &Open) -> String {
    let mut out = Vec::new();
    open.write_news(&mut out);
    let text = String::from_utf8(out).unwrap();
    let all: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("data: ")).collect();
    all.join(", ")
}

#[test]
fn listening() {
    let app = app();
    let lines = app.kept.read().lines.clone();
    let listen = |target| app.respond(&Request::new("GET", target, "")).live.unwrap();
    let (one, two) = (listen("/live/1"), listen("/live/2"));
    // Announcing again, or leaving, while everyone gets the news.
    let mut two = Some(two);
    lines.each(|who, line| {
        lines.each(|_, _| {});
        line.send(&(who.0 * 10));
        if who.0 == 1 {
            assert_eq!(news(&two.take().unwrap()), "2");
        }
    });
    assert_eq!(news(&one), "1, 10");
    assert_eq!(lines.count(), 1);
    // Who does not read is cut off, and nobody waits for them.
    for n in 0..1000i64 {
        lines.each(|_, line| line.send(&n));
    }
    let mut out = Vec::new();
    assert!(one.write_news(&mut out), "it must close");
    assert!(out.len() < 1000 * "data: 1\n\n".len());
    drop(one);
    assert_eq!(lines.count(), 0);

    assert_eq!(ask(&app, "GET", "/live/-1", ""), r#"400 {"error":"not below zero"}"#);
    assert_eq!(lines.count(), 0);
    assert!(ask(&app, "HEAD", "/live/1", "").starts_with("405"));
    assert!(ask(&app, "POST", "/live/1", "").starts_with("405"));
}

#[test]
fn checking_what_is_sent() {
    let app = app();
    let post = |body: &str| ask(&app, "POST", "/order", body);
    assert!(post(r#"{"id":1,"lines":[{"price":2.5},{"price":1}],"extra":true}"#).starts_with("200"));
    assert!(post(r#"{"id":1,"lines":[],"note":null}"#).starts_with("200"));
    let error = |body: &str| {
        let reply = post(body);
        let json = parse(reply.strip_prefix("400 ").expect(&reply)).unwrap();
        json.get("error").as_str().unwrap().to_string()
    };
    assert_eq!(error(""), "nothing was sent, and an Order is needed");
    assert_eq!(error("[]"), "what was sent must be an Order");
    assert!(error("{").starts_with("what was sent is not JSON"));
    assert_eq!(
        error("{}"),
        "`id` is missing: it must be an Id (a whole number, 0 or more)"
    );
    assert_eq!(
        error(r#"{"id":-1,"lines":[]}"#),
        "`id` must be an Id (a whole number, 0 or more)"
    );
    assert_eq!(error(r#"{"id":1,"lines":[],"note":5}"#), "`note` must be a Text");
    assert_eq!(
        error(r#"{"id":1,"lines":[{"price":1},{"price":"2"}]}"#),
        "`lines[1].price` must be a Decimal (a number)"
    );
    // So deep that reading it would run out of memory.
    let deep = "[".repeat(200_000);
    assert!(error(&deep).contains("not JSON"));
}

#[test]
fn rules() {
    use crate::rules::describe;
    let wrong = |rule: Rule, json: &str| rule.broken(&parse(json).unwrap()).unwrap_or_default();
    assert_eq!(wrong(Rule::MinSize(1), r#""""#), "is empty");
    assert_eq!(wrong(Rule::MinSize(1), "[]"), "is empty");
    assert_eq!(wrong(Rule::MinSize(1), r#"" ""#), "");
    // Letters, not bytes.
    assert_eq!(wrong(Rule::MaxSize(2), r#""éé""#), "");
    assert_eq!(wrong(Rule::MaxSize(2), r#""abc""#), "must have at most 2 letters");
    assert_eq!(wrong(Rule::MaxSize(1), "[1,2]"), "must have at most 1 item");
    assert_eq!(wrong(Rule::MinSize(2), "[1]"), "must have at least 2 items");
    assert_eq!(wrong(Rule::AtLeast(18.0), "17.9"), "must be at least 18");
    assert_eq!(wrong(Rule::AtLeast(18.0), "18"), "");
    assert_eq!(wrong(Rule::AtMost(-1.5), "-1"), "must be at most -1.5");
    assert_eq!(wrong(Rule::MoreThan(0.0), "0"), "must be more than 0");
    assert_eq!(wrong(Rule::LessThan(2.0), "2"), "must be less than 2");
    assert_eq!(wrong(Rule::Contains("@"), r#""a""#), "must contain \"@\"");
    assert_eq!(wrong(Rule::StartsWith("a"), r#""ba""#), "must start with \"a\"");
    assert_eq!(wrong(Rule::EndsWith("a"), r#""ab""#), "must end with \"a\"");
    assert_eq!(wrong(Rule::EndsWith("a"), r#""ba""#), "");

    let schema = |rules: &[Rule], list| {
        let mut fields = vec![("minimum".to_string(), Json::Number(0.0))];
        describe(rules, list, &mut fields);
        Json::Object(fields).to_string()
    };
    assert_eq!(schema(&[], false), r#"{"minimum":0}"#);
    assert_eq!(
        schema(&[Rule::AtLeast(5.0), Rule::LessThan(9.0)], false),
        r#"{"minimum":5,"exclusiveMaximum":9,"x-marteko-rules":"at least 5, less than 9"}"#
    );
    assert_eq!(
        schema(&[Rule::MinSize(1), Rule::MinSize(3), Rule::EndsWith(".nl")], false),
        r#"{"minimum":0,"minLength":3,"allOf":[{"pattern":"\\.nl$"}],"x-marteko-rules":"not empty, at least 3 letters, ends with \".nl\""}"#
    );
    assert!(schema(&[Rule::MaxSize(3)], true).contains(r#""maxItems":3"#));
}

#[test]
fn documentation() {
    let app = app();
    let api = ask(&app, "GET", "/openapi.json", "");
    let api = parse(api.strip_prefix("200 ").unwrap()).unwrap();
    let total = api.get("paths").get("/total");
    assert!(!total.get("get").is_null() && !total.get("post").is_null());
    let order = api.get("components").get("schemas").get("Order");
    let needed: Vec<&str> = order.get("required").as_array().iter().filter_map(Json::as_str).collect();
    assert_eq!(needed, ["id", "lines"]);
    let lines = order.get("properties").get("lines");
    assert_eq!(lines.get("x-marteko").as_str(), Some("List of Line"));
    assert!(ask(&app, "GET", "/docs", "").starts_with("200 <!doctype html>"));

    let quiet = App { openapi: None, ..app };
    assert!(ask(&quiet, "GET", "/docs", "").starts_with("404"));
}

fn read_text_request(text: &str) -> Arriving {
    let mut arriving = Arriving::from([9, 9, 9, 9].into());
    for piece in text.as_bytes().chunks(1000) {
        arriving.space()[..piece.len()].copy_from_slice(piece);
        arriving.arrived(piece.len());
    }
    arriving
}

fn one(text: &str) -> Request {
    match read_text_request(text).next() {
        Step::Answer(request) => request,
        _ => panic!("this is a whole request: {text}"),
    }
}

#[test]
fn reading_http() {
    let r = one("POST /a?b=c HTTP/1.1\r\nHost: x\r\ncontent-length: 2\r\n\r\nhiX");
    assert_eq!((r.method.as_str(), r.path.as_str(), r.raw_query.as_str()), ("POST", "/a", "b=c"));
    assert_eq!((r.body.as_slice(), r.keep_open), (b"hi".as_slice(), true));
    let r = one("GET / HTTP/1.1\r\nConnection: Close\r\n\r\n");
    assert!(!r.keep_open);

    let visitor_behind = |proxy: bool, headers: &str, peer: &str| {
        let mut r = one(&format!("GET / HTTP/1.1\r\n{headers}\r\n"));
        assert_eq!(r.peer.to_string(), "9.9.9.9");
        r.peer = peer.parse().unwrap();
        r.visitor_behind(proxy).to_string()
    };
    let visitor = |headers: &str, peer: &str| visitor_behind(false, headers, peer);
    // Only a web server on this computer can say for whom it asks.
    let twice = "X-Forwarded-For: 6.6.6.6, 1.2.3.4\r\n";
    assert_eq!(visitor(twice, "9.9.9.9"), "9.9.9.9");
    assert_eq!(visitor(twice, "127.0.0.1"), "1.2.3.4");
    // Or one in front, in the cloud.
    assert_eq!(visitor_behind(true, twice, "9.9.9.9"), "1.2.3.4");
    assert_eq!(visitor_behind(true, "", "9.9.9.9"), "9.9.9.9");
    assert_eq!(visitor("x-forwarded-for: 6.6.6.6\r\nX-Forwarded-For: [2001:db8::1]:80\r\n", "::1"), "2001:db8::1");
    assert_eq!(visitor("X-Forwarded-For: unknown\r\n", "127.0.0.1"), "127.0.0.1");

    let status = |text: &str| match read_text_request(text).next() {
        Step::Broken(status, _) => status,
        Step::More | Step::GoOn => 0,
        Step::Answer(_) => 200,
    };
    assert_eq!(status(""), 0);
    assert_eq!(status("GET / HT"), 0);
    assert_eq!(status("hello\r\n\r\n"), 400);
    assert_eq!(status("GET / HTTP/2\r\n\r\n"), 400);
    assert_eq!(status("POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nhi"), 0);
    assert_eq!(status("POST / HTTP/1.1\r\nContent-Length: +2\r\n\r\nhi"), 400);
    assert_eq!(status("POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nhi"), 400);
    assert_eq!(status("POST / HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n"), 413);
    assert_eq!(status("POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"), 411);
    assert_eq!(status(&format!("GET / HTTP/1.1\r\nx: {}\r\n\r\n", "y".repeat(20_000))), 431);

    let mut r = read_text_request("POST / HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 1\r\n\r\n");
    assert!(matches!(r.next(), Step::GoOn));
    assert!(matches!(r.next(), Step::More));
    // Two requests at once.
    let mut r = read_text_request("GET /a HTTP/1.1\n\nGET /b HTTP/1.1\r\n\r\nGET");
    for path in ["/a", "/b"] {
        assert!(matches!(r.next(), Step::Answer(r) if r.path == path));
    }
    assert!(matches!(r.next(), Step::More));
}

#[test]
fn addresses_with_special_letters() {
    assert_eq!(decode("a%20b+c", true).as_deref(), Some("a b c"));
    assert_eq!(decode("a%20b+c", false).as_deref(), Some("a b+c"));
    assert_eq!(decode("%C3%A9%", false).as_deref(), Some("é%"));
    assert_eq!(decode("%+1", false).as_deref(), Some("%+1"));
    assert_eq!(decode("%ff", false), None);
    let r = Request::new("GET", "/x?caf%C3%A9=1&empty", "");
    assert_eq!(r.query("café").as_deref(), Some("1"));
    assert_eq!(r.query("empty").as_deref(), Some(""));
    assert_eq!(r.query("no"), None);
}

/// Real connections. Every test runs with both ways to handle them.
mod connections {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    use super::*;

    type Run = fn(&TcpListener, Box<crate::http::Respond>) -> std::io::Result<()>;

    const WAYS: &[Run] = &[
        #[cfg(windows)]
        crate::shared::run,
        #[cfg(target_os = "linux")]
        crate::crew::run,
        crate::threads::run,
    ];

    /// The one that servers use.
    #[cfg(any(windows, target_os = "linux"))]
    const BEST: Run = WAYS[0];

    struct Server {
        port: u16,
        lines: Lines<(i64,)>,
    }

    fn start(run: Run) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = app();
        let lines = app.kept.read().lines.clone();
        std::thread::spawn(move || {
            let respond = move |r: &Request| match r.path.as_str() {
                "/panic" => panic!("on purpose"),
                "/size" => Response::json(200, r.body.len().to_string()),
                "/large" => Response::json(200, "x".repeat(5_000_000)),
                _ => app.respond(r),
            };
            run(&listener, Box::new(respond))
        });
        Server { port, lines }
    }

    /// More visitors than threads wait for another server, and one does not.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn waiting_for_another_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Server { port: listener.local_addr().unwrap().port(), lines: Lines::default() };
        static GO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        std::thread::spawn(move || {
            let respond = |r: &Request| {
                if r.path == "/slow" {
                    while !GO.load(std::sync::atomic::Ordering::Relaxed) {
                        #[cfg(windows)]
                        crate::fibers::sleep(Duration::from_millis(20));
                        #[cfg(not(windows))]
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                Response::json(200, "1".into())
            };
            BEST(&listener, Box::new(respond))
        });
        let mut slow: Vec<Visitor> = (0..3000).map(|_| server.visit()).collect();
        slow.iter_mut().for_each(|v| v.write("GET /slow HTTP/1.1
Host: x

"));

        let mut quick = server.visit();
        quick.write("GET /quick HTTP/1.1
Host: x

");

        assert_eq!(quick.line(), "HTTP/1.1 200 OK");
        GO.store(true, std::sync::atomic::Ordering::Relaxed);
        for mut v in slow {
            assert_eq!(v.line(), "HTTP/1.1 200 OK");
        }
    }

    struct Visitor(BufReader<TcpStream>);

    impl Server {
        fn visit(&self) -> Visitor {
            let stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            Visitor(BufReader::new(stream))
        }

        fn wait_for_listeners(&self, count: usize) {
            let begin = Instant::now();
            while self.lines.count() != count {
                assert!(begin.elapsed() < Duration::from_secs(10), "{}", self.lines.count());
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    impl Visitor {
        fn write(&mut self, text: &str) {
            self.0.get_mut().write_all(text.as_bytes()).unwrap();
        }

        fn line(&mut self) -> String {
            let mut line = String::new();
            self.0.read_line(&mut line).unwrap();
            line.trim_end().to_string()
        }

        /// "status body"
        fn read(&mut self) -> String {
            let first = self.line();
            let status = first.split(' ').nth(1).unwrap_or("closed").to_string();
            let mut length = 0;
            loop {
                let line = self.line();
                if line.is_empty() {
                    break;
                }
                if let Some(l) = line.strip_prefix("Content-Length: ") {
                    length = l.parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            self.0.read_exact(&mut body).unwrap();
            format!("{status} {}", String::from_utf8(body).unwrap())
        }

        fn closed(&mut self) -> bool {
            matches!(self.0.read(&mut [0; 1]), Ok(0) | Err(_))
        }
    }

    const ASK: &str = "GET /n/5 HTTP/1.1\r\n\r\n";

    #[test]
    fn many_requests_over_one_connection() {
        for run in WAYS {
            let server = start(*run);
            let mut v = server.visit();
            for _ in 0..3 {
                v.write(ASK);
                assert_eq!(v.read(), "200 5");
            }
            // All at once, and more than one turn.
            v.write(&ASK.repeat(500));
            for _ in 0..500 {
                assert_eq!(v.read(), "200 5");
            }
            // One letter at a time.
            for letter in ASK.chars() {
                v.write(&letter.to_string());
            }
            assert_eq!(v.read(), "200 5");
            // A bug in an answer does not stop the others.
            v.write("GET /panic HTTP/1.1\r\n\r\n");
            assert!(v.read().starts_with("500"));
            v.write("GET /n/6 HTTP/1.1\r\nConnection: close\r\n\r\n");
            assert_eq!(v.read(), "200 6");
            assert!(v.closed());
        }
    }

    #[test]
    fn broken_and_half_requests() {
        for run in WAYS {
            let server = start(*run);
            let mut v = server.visit();
            v.write("hello\r\n\r\n");
            assert!(v.read().starts_with("400"));
            assert!(v.closed());
            // Leaves halfway: nobody else notices.
            let mut half = server.visit();
            half.write("POST /size HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc");
            drop(half);
            // Stops sending, but still listens for the answer.
            let mut v = server.visit();
            v.write(ASK);
            v.0.get_ref().shutdown(Shutdown::Write).unwrap();
            assert_eq!(v.read(), "200 5");
            assert!(v.closed());
        }
    }

    #[test]
    fn a_lot_of_data() {
        for run in WAYS {
            let server = start(*run);
            let mut v = server.visit();
            let size = 2 * 1024 * 1024;
            v.write(&format!(
                "POST /size HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: {size}\r\n\r\n"
            ));
            assert_eq!(v.line(), "HTTP/1.1 100 Continue");
            assert_eq!(v.line(), "");
            v.write(&"x".repeat(size));
            assert_eq!(v.read(), format!("200 {size}"));
            // Someone who does not read yet does not hold up the others.
            v.write("GET /large HTTP/1.1\r\n\r\n");
            let mut slow: Vec<Visitor> = (0..100).map(|_| server.visit()).collect();
            for s in &mut slow {
                s.write("GET /large HTTP/1.1\r\n\r\n");
            }
            let mut other = server.visit();
            other.write(ASK);
            assert_eq!(other.read(), "200 5");
            assert_eq!(v.read().len(), 4 + 5_000_000);
            assert_eq!(slow.pop().unwrap().read().len(), 4 + 5_000_000);
        }
    }

    #[test]
    fn listening_over_a_connection() {
        for run in WAYS {
            let server = start(*run);
            let mut all: Vec<Visitor> = (0..50).map(|_| server.visit()).collect();
            for v in &mut all {
                v.write("GET /live/1 HTTP/1.1\r\n\r\n");
                assert_eq!(v.line(), "HTTP/1.1 200 OK");
                while !v.line().is_empty() {}
                assert_eq!((v.line(), v.line()), ("data: 1".into(), String::new()));
            }
            server.wait_for_listeners(50);
            // From many threads at once: everyone gets everything.
            std::thread::scope(|s| {
                for _ in 0..4 {
                    s.spawn(|| {
                        for n in 0..50i64 {
                            server.lines.each(|_, line| line.send(&n));
                        }
                    });
                }
            });
            for v in &mut all {
                let mut sum = 0;
                for _ in 0..200 {
                    sum += v.line().strip_prefix("data: ").unwrap().parse::<i64>().unwrap();
                    v.line();
                }
                assert_eq!(sum, 4 * (0..50).sum::<i64>());
            }
        }
    }

    /// Long enough for Linux to take their thread away, also halfway a request.
    #[test]
    fn quiet_for_a_while() {
        for run in WAYS {
            let server = start(*run);
            let mut all: Vec<Visitor> = (0..20).map(|_| server.visit()).collect();
            for (i, v) in all.iter_mut().enumerate() {
                v.write(if i % 2 == 0 { ASK } else { &ASK[..9] });
            }

            std::thread::sleep(Duration::from_millis(1500));

            for (i, v) in all.iter_mut().enumerate() {
                v.write(if i % 2 == 0 { ASK } else { &ASK[9..] });
                assert_eq!(v.read(), "200 5");
                if i % 2 == 0 {
                    assert_eq!(v.read(), "200 5");
                }
            }
        }
    }

    /// Who does not read their news does not hold up the others, and is sent away.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn news_for_someone_who_does_not_read() {
        let server = start(BEST);
        let mut all = [server.visit(), server.visit()];
        for v in &mut all {
            v.write("GET /live/1 HTTP/1.1\r\n\r\n");
            while !v.line().is_empty() {}
            assert_eq!((v.line(), v.line()), ("data: 1".into(), String::new()));
        }
        server.wait_for_listeners(2);
        let [mut reads, mut sleeps] = all;
        let news = "x".repeat(100_000);

        for _ in 0..400 {
            server.lines.each(|_, line| line.send(&news));
            assert_eq!(reads.line().len(), news.len() + 8);
            reads.line();
        }

        // They still get what was on its way.
        while !sleeps.closed() {}
        server.wait_for_listeners(1);
    }

    /// They all come at the same moment, before the server looks.
    #[cfg(not(windows))]
    #[test]
    fn a_crowd_at_the_door() {
        let listener = crate::http::open("127.0.0.1", 0).unwrap();
        let address = listener.local_addr().unwrap();

        // macOS keeps at most `kern.ipc.somaxconn` (128 by default) waiting, and resets the rest.
        let crowd = if cfg!(target_os = "macos") { 100 } else { 500 };
        let begin = Instant::now();
        let all: Vec<TcpStream> = (0..crowd).map(|_| TcpStream::connect(address).unwrap()).collect();

        assert!(begin.elapsed() < Duration::from_millis(900), "{:?}", begin.elapsed());
        drop(all);
    }

    /// They all come at the same moment, before the server looks.
    #[cfg(windows)]
    #[test]
    fn a_crowd_at_the_door() {
        for at in ["127.0.0.1:0", "[::1]:0"] {
            let listener = crate::shared::open(at.parse().unwrap()).unwrap();
            let address = listener.local_addr().unwrap();

            let begin = Instant::now();
            let all: Vec<TcpStream> = (0..500).map(|_| TcpStream::connect(address).unwrap()).collect();

            assert!(begin.elapsed() < Duration::from_millis(400), "{:?}", begin.elapsed());
            assert_eq!(crate::shared::open(address).unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
            drop(all);
        }
    }

    /// Not with a thread for everyone: that has a lower limit, and hears later that
    /// someone left.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn thousands_of_connections() {
        let server = start(BEST);
        let mut all: Vec<Visitor> = (0..3000).map(|_| server.visit()).collect();
        for v in &mut all {
            v.write("GET /live/1 HTTP/1.1\r\n\r\n");
        }
        server.wait_for_listeners(3000);
        let mut v = server.visit();
        v.write(ASK);
        assert_eq!(v.read(), "200 5");
        all.truncate(10);
        server.wait_for_listeners(10);
        drop(all);
        server.wait_for_listeners(0);
    }
}

#[test]
fn a_copy_of_what_the_server_keeps() {
    let kept = Kept::new(1);
    let (old, same) = (kept.copy(), kept.copy());
    *kept.change() = 2;

    assert!(Arc::ptr_eq(&old, &same));
    assert_eq!((*old, *kept.copy()), (1, 2));
}
