use crate::http::{Broken, decode, read};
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
        run,
    };
    let field = |name, optional, schema| FieldInfo {
        name,
        about: "",
        optional,
        schema,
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
    format!("{} {}", r.status, r.body)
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
            assert_eq!(two.take().unwrap().news.try_iter().collect::<Vec<_>>(), ["2"]);
        }
    });
    assert_eq!(one.news.try_iter().collect::<Vec<_>>(), ["1", "10"]);
    assert_eq!(lines.count(), 1);
    // Who does not read is cut off, and nobody waits for them.
    for n in 0..1000i64 {
        lines.each(|_, line| line.send(&n));
    }
    assert!(one.news.iter().count() < 1000);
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
    assert_eq!(lines.get("x-blast").as_str(), Some("List of Line"));
    assert!(ask(&app, "GET", "/docs", "").starts_with("200 <!doctype html>"));

    let quiet = App { openapi: None, ..app };
    assert!(ask(&quiet, "GET", "/docs", "").starts_with("404"));
}

fn read_text_request(text: &str) -> Result<Request, Broken> {
    read(&mut text.as_bytes(), &mut Vec::new())
}

#[test]
fn reading_http() {
    let r = read_text_request("POST /a?b=c HTTP/1.1\r\nHost: x\r\ncontent-length: 2\r\n\r\nhiX").unwrap();
    assert_eq!((r.method.as_str(), r.path.as_str(), r.raw_query.as_str()), ("POST", "/a", "b=c"));
    assert_eq!((r.body.as_slice(), r.keep_open), (b"hi".as_slice(), true));
    let r = read_text_request("GET / HTTP/1.1\r\nConnection: Close\r\n\r\n").unwrap();
    assert!(!r.keep_open);

    let status = |text: &str| match read_text_request(text) {
        Err(Broken::Answer(status, _)) => status,
        Err(Broken::Gone) => 0,
        Ok(_) => 200,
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

    let mut out = Vec::new();
    let text = "POST / HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 1\r\n\r\n1";
    assert!(read(&mut text.as_bytes(), &mut out).is_ok());
    assert!(out.starts_with(b"HTTP/1.1 100"));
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
