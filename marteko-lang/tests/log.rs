//! `log`: what the compiler checks, what comes on the screen, and what goes to a program
//! that knows OpenTelemetry.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use common::{Running, error, files};

#[test]
fn rules() {
    let in_function = |line: &str| {
        error(&format!(
            "server Shop\ntype Pen\n    Id id\n    Password code\nfunction f\ninput: Pen pen\n    {line}\nanswer load \"/x\"\nreturns: Number\n    return 1"
        ))
    };
    assert!(error("log \"hi\"").contains("only a server has `log`"));
    assert!(in_function("log \"it is {code of pen}\"").contains("a Password is never in the log"));
    assert!(in_function("log code of pen").contains("a Password is never in the log"));
    assert!(in_function("log error \"it is {pen}\"").contains("a Pen cannot be in the log as a whole"));
    // There is no `error` here.
    assert!(in_function("log error").contains("`error`"));
}

const SHOP: &str = r#"server Shop

type Pen
    Id id
    Text name

database ShopData
    List of Pen pens

// Asks another server, and stores something
answer post "/pens/{name}"
input: Text name
uses: ShopData
can fail
    at the same time
        Text one = run Ask with "one"
        Text two = run Ask with "two"
    Pen pen = new Pen with id 0, name name
    add pen to pens
    log "{name of pen} is there, with {one} and {count of pens}"
    if name is "bad"
        log warning "this is {1 + 1}"
        Text ink = run Fill
            if it fails
                log error
                return

action Fill
returns: Text
can fail
    fail "no ink"

action Ask
input: Text what
returns: Text
can fail
    return load "{env}/{what}"
"#;

/// Keeps what it gets: the address, the headers and the content.
fn other_server() -> (String, Receiver<(String, Vec<u8>)>) {
    let door = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", door.local_addr().unwrap());
    let (say, hear) = channel();
    std::thread::spawn(move || {
        for stream in door.incoming() {
            let say = say.clone();
            std::thread::spawn(move || answer(stream.unwrap(), |head, body| drop(say.send((head, body)))));
        }
    });
    (address, hear)
}

fn answer(stream: TcpStream, got: impl Fn(String, Vec<u8>)) {
    let mut reader = BufReader::new(stream);
    loop {
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            if reader.read_line(&mut head).unwrap_or(0) == 0 {
                return;
            }
        }
        let lower = head.to_lowercase();
        let length = lower.split("content-length: ").nth(1).map_or(0, |l| l.lines().next().unwrap().parse().unwrap());
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        got(head, body);
        let reply = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\nok";
        reader.get_mut().write_all(reply.as_bytes()).unwrap();
    }
}

struct Stop(Child);

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts the shop. Gives its port, and the lines it shows.
fn start(exe: &Path, env: &[(&str, &str)]) -> (Stop, u16, Receiver<String>) {
    let data = exe.parent().unwrap().join(format!("data-{}", env.len()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    let mut child = Command::new(exe)
        .env("PORT", "0")
        .env("MARTEKO_DATA", data)
        .env_remove("MARTEKO_LOG")
        .envs(env.iter().copied())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = BufReader::new(child.stdout.take().unwrap());
    let (say, hear) = channel();
    std::thread::spawn(move || out.lines().map_while(Result::ok).try_for_each(|l| say.send(l)));
    let stop = Stop(child);
    let first = hear.recv_timeout(Duration::from_secs(20)).unwrap();
    let digits = first.split("localhost:").nth(1).unwrap().chars().take_while(char::is_ascii_digit);
    (stop, digits.collect::<String>().parse().unwrap(), hear)
}

fn post(port: u16, path: &str, headers: &str) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(stream, "POST {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}Content-Length: 0\r\n\r\n").unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 204"), "{reply}");
}

/// Everything until a line about the request itself.
fn lines(hear: &Receiver<String>, last: &str) -> Vec<String> {
    let mut all = Vec::new();
    while all.last().is_none_or(|l: &String| !l.contains(last)) {
        all.push(hear.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| panic!("no {last} in {all:#?}")));
    }
    all
}

#[test]
fn shows_and_sends() {
    let (far, asked) = other_server();
    let (collector, sent) = other_server();
    let exe = Running::build("log", &files(&[("shop.mko", &SHOP.replace("{env}", &far))]));

    // On your own computer: lines to read.
    let (_stop, port, hear) = start(&exe, &[]);
    post(port, "/pens/bad", "");
    let all = lines(&hear, "204");
    let ends = |end: &str| assert!(all.iter().any(|l| l.ends_with(end)), "no {end} in {all:#?}");
    ends("  info     bad is there, with ok and 1  (POST /pens/{name})");
    ends("  warning  this is 2  (POST /pens/{name})");
    ends("  error    no ink  (POST /pens/{name})");
    ends(" ms");
    assert!(!asked.try_iter().any(|(head, _)| head.contains("traceparent")), "nobody asked for traces");

    // Only what is bad.
    let (_stop, port, hear) = start(&exe, &[("MARTEKO_LOG", "warning")]);
    post(port, "/pens/bad", "");
    let all = lines(&hear, "ink");
    assert!(!all.iter().any(|l| l.contains("info")), "{all:#?}");

    // In the cloud: JSON, and everything goes to the collector.
    let (_stop, port, hear) = start(
        &exe,
        &[("MARTEKO_LOG_FORMAT", "json"), ("OTEL_EXPORTER_OTLP_ENDPOINT", &collector), ("OTEL_EXPORTER_OTLP_HEADERS", "api-key=me")],
    );
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";
    asked.try_iter().count();
    post(port, "/pens/blue", &format!("traceparent: 00-{trace}-00f067aa0ba902b7-01\r\n"));
    let all = lines(&hear, "204");
    let line = all.iter().find(|l| l.contains("is there")).unwrap();
    assert!(line.contains("\"values\":{\"pen.name\":\"blue\",\"one\":\"ok\",\"pens.count\":1}"), "{line}");
    assert!(all.iter().all(|l| l.starts_with('{') && l.ends_with('}') && l.contains(trace)), "{all:#?}");
    let heads: Vec<String> = asked.try_iter().map(|(head, _)| head).collect();
    assert_eq!(heads.iter().filter(|h| h.contains(&format!("traceparent: 00-{trace}-"))).count(), 2, "{heads:#?}");

    let (mut spans, mut logs) = (String::new(), String::new());
    let until = Instant::now() + Duration::from_secs(15);
    while (!spans.contains("INSERT pens") || !logs.contains("is there")) && Instant::now() < until {
        let Ok((head, body)) = sent.recv_timeout(Duration::from_secs(15)) else { break };
        assert!(head.contains("api-key: me") && head.contains("application/x-protobuf"), "{head}");
        let text = String::from_utf8_lossy(&body).into_owned();
        if head.contains("/v1/traces") { spans += &text } else { logs += &text }
    }
    for name in ["Shop", "POST /pens/{name}", "INSERT pens", "Ask", "GET 127.0.0.1", "http.route"] {
        assert!(spans.contains(name), "no {name} in {spans:?}");
    }
    assert!(logs.contains("is there") && logs.contains("pen.name"), "{logs:?}");
}
