//! Sends traces, numbers and lines of the log to a program that knows OpenTelemetry, with
//! OTLP over HTTP. The environment has the names that every language uses:
//!
//! - `OTEL_EXPORTER_OTLP_ENDPOINT`: where to. Without it, nothing is sent
//! - `OTEL_EXPORTER_OTLP_HEADERS`: `name=value,other=value`, such as a key
//! - `OTEL_SERVICE_NAME` and `OTEL_RESOURCE_ATTRIBUTES`: who this is
//! - `OTEL_TRACES_SAMPLER=parentbased_traceidratio` with `OTEL_TRACES_SAMPLER_ARG=0.1`:
//!   only one of ten traces
//!
//! Nobody waits for this. When it goes wrong for too long, what does not fit is lost.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use marteko::json::Json;

use crate::client::Ask;
use crate::log::{self, Level, Record};
use crate::trace::{Done, Kind, Place};

/// More of them do not wait.
const MAX_WAITING: usize = 20_000;
/// At most this many go at once.
const MAX_AT_ONCE: usize = 2_000;
const PAUSE: Duration = Duration::from_secs(1);
const NUMBERS: Duration = Duration::from_secs(60);
const PATIENCE: Duration = Duration::from_secs(10);
/// When the server stops, there is not much time.
const LAST_PATIENCE: Duration = Duration::from_secs(3);
/// Says only this often that it does not work.
const COMPLAIN: Duration = Duration::from_secs(60);

/// Up to how many seconds each group of requests takes.
const BOUNDS: [f64; 14] =
    [0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0];

#[derive(Debug)]
struct Target {
    endpoint: String,
    headers: Vec<(String, String)>,
    /// A `Resource`: who sends this.
    who: Vec<u8>,
    /// Which part of the traces is sent.
    part: f64,
    start: SystemTime,
}

static TARGET: OnceLock<Target> = OnceLock::new();

pub(crate) fn is_on() -> bool {
    TARGET.get().is_some()
}

/// Every server that takes part in a trace decides the same.
pub(crate) fn is_chosen(trace: u128) -> bool {
    TARGET.get().is_some_and(|t| chosen(trace, t.part))
}

fn chosen(trace: u128, part: f64) -> bool {
    // The last 63 bits, as in other languages.
    part >= 1.0 || ((trace as u64 >> 1) as f64) < part * (1u64 << 63) as f64
}

impl Target {
    /// `None`: nobody asked for this.
    fn read(server: &str, env: impl Fn(&str) -> Option<String>) -> Result<Option<Target>, String> {
        let env = |name: &str| env(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let Some(endpoint) = env("OTEL_EXPORTER_OTLP_ENDPOINT") else {
            return Ok(None);
        };
        if env("OTEL_SDK_DISABLED").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
            return Ok(None);
        }
        if !endpoint.starts_with("http://") && !endpoint.starts_with("https://") {
            return Err("OTEL_EXPORTER_OTLP_ENDPOINT does not start with http:// or https://".into());
        }
        if env("OTEL_EXPORTER_OTLP_PROTOCOL").is_some_and(|p| p != "http/protobuf") {
            return Err("OTEL_EXPORTER_OTLP_PROTOCOL can only be http/protobuf here. The address for that often ends with :4318".into());
        }
        let mut values = pairs(&env("OTEL_RESOURCE_ATTRIBUTES").unwrap_or_default());
        if let Some(name) = env("OTEL_SERVICE_NAME") {
            values.retain(|(n, _)| n != "service.name");
            values.push(("service.name".into(), name));
        } else if !values.iter().any(|(n, _)| n == "service.name") {
            values.push(("service.name".into(), server.into()));
        }
        values.push(("telemetry.sdk.name".into(), "marteko".into()));
        values.push(("telemetry.sdk.language".into(), "rust".into()));
        let mut who = Vec::new();
        for (name, value) in values {
            message(&mut who, 1, &pair(&name, &Json::String(value)));
        }
        let part = match env("OTEL_TRACES_SAMPLER").as_deref() {
            Some("always_off" | "parentbased_always_off") => 0.0,
            Some("traceidratio" | "parentbased_traceidratio") => {
                let part = env("OTEL_TRACES_SAMPLER_ARG").unwrap_or("1".into());
                part.parse().ok().filter(|p| (0.0..=1.0).contains(p)).ok_or_else(|| {
                    format!("OTEL_TRACES_SAMPLER_ARG is \"{part}\", and it must be from 0 to 1")
                })?
            }
            _ => 1.0,
        };
        Ok(Some(Target {
            endpoint: endpoint.trim_end_matches('/').into(),
            headers: pairs(&env("OTEL_EXPORTER_OTLP_HEADERS").unwrap_or_default()),
            who,
            part,
            start: SystemTime::now(),
        }))
    }

    fn send(&self, what: &str, body: &[u8], patience: Duration) -> Result<(), Failed> {
        let url = format!("{}/v1/{what}", self.endpoint);
        let ask = Ask {
            method: "POST",
            url: &url,
            headers: self.headers.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect(),
            body: Some(("application/x-protobuf", body)),
            until: Instant::now() + patience,
            patience,
            redirects: 0,
            most: crate::client::MAX_REPLY,
            far: true,
        };
        match ask.run() {
            Ok(came) if (200..300).contains(&came.status) => Ok(()),
            Ok(came) => Err(Failed {
                why: format!("it answers {}", came.status),
                again: matches!(came.status, 429 | 502 | 503 | 504),
            }),
            Err(e) => Err(Failed { why: e.to_string(), again: true }),
        }
    }
}

struct Failed {
    why: String,
    /// Later it can work.
    again: bool,
}

/// `name=value,other=value`, where `%20` is a space.
fn pairs(text: &str) -> Vec<(String, String)> {
    let parts = text.split(',').filter_map(|p| p.split_once('='));
    let read = |s: &str| crate::http::decode(s.trim(), false);
    parts.filter_map(|(n, v)| Some((read(n)?, read(v)?))).filter(|(n, _)| !n.is_empty()).collect()
}

// ----------------------------------------------------------------------
// What waits to be sent
// ----------------------------------------------------------------------

#[derive(Default)]
struct Waiting {
    spans: Vec<Done>,
    lines: Vec<Record>,
    lost: usize,
}

static WAITING: Mutex<Waiting> = Mutex::new(Waiting { spans: Vec::new(), lines: Vec::new(), lost: 0 });
static TIMES: Mutex<Option<HashMap<Who, Times>>> = Mutex::new(None);
/// Only one thread sends at a time.
static SENDING: Mutex<()> = Mutex::new(());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn keep_span(done: Done) {
    if is_on() {
        let mut waiting = lock(&WAITING);
        if waiting.spans.len() < MAX_WAITING { waiting.spans.push(done) } else { waiting.lost += 1 }
    }
}

pub(crate) fn keep_lines(lines: &mut Vec<Record>) {
    if is_on() {
        let mut waiting = lock(&WAITING);
        let room = MAX_WAITING.saturating_sub(waiting.lines.len()).min(lines.len());
        waiting.lost += lines.len() - room;
        waiting.lines.extend(lines.drain(..room));
    }
}

/// Requests that are counted together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Side {
    Server,
    Client,
}

type Who = (Side, &'static str, String, u16);

/// How long they took.
#[derive(Clone, Default)]
struct Times {
    counts: [u64; BOUNDS.len() + 1],
    seconds: f64,
}

pub(crate) fn measure(kind: Kind, method: &'static str, name: &str, status: u16, time: Duration) {
    let side = if kind == Kind::Client { Side::Client } else { Side::Server };
    let seconds = time.as_secs_f64();
    let mut times = lock(&TIMES);
    let one = times.get_or_insert_default().entry((side, method, name.into(), status)).or_default();
    one.counts[BOUNDS.partition_point(|b| *b < seconds)] += 1;
    one.seconds += seconds;
}

/// Starts sending, when the environment says where to.
pub(crate) fn start(server: &str) {
    let target = match Target::read(server, |name| std::env::var(name).ok()) {
        Ok(Some(target)) => target,
        Ok(None) => return,
        Err(why) => return log::warning(format_args!("OpenTelemetry is off: {why}")),
    };
    let target = TARGET.get_or_init(|| target);
    let work = move || {
        let mut numbers = Instant::now();
        let mut complained: Option<Instant> = None;
        loop {
            std::thread::sleep(PAUSE);
            let too = numbers.elapsed() >= NUMBERS;
            if too {
                numbers = Instant::now();
            }
            if let Err(why) = send_all(target, too, PATIENCE)
                && complained.is_none_or(|at| at.elapsed() >= COMPLAIN)
            {
                complained = Some(Instant::now());
                log::warning(format_args!("cannot send to OTEL_EXPORTER_OTLP_ENDPOINT: {why}"));
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().name("telemetry".into()).spawn(work) {
        log::warning(format_args!("OpenTelemetry is off: {e}"));
    }
}

/// The server stops: what is left goes now.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn flush() {
    if let Some(target) = TARGET.get() {
        let _ = send_all(target, true, LAST_PATIENCE);
    }
}

fn send_all(target: &Target, numbers: bool, patience: Duration) -> Result<(), String> {
    let _alone = lock(&SENDING);
    let Waiting { mut spans, mut lines, lost } = std::mem::take(&mut *lock(&WAITING));
    let mut result = if lost > 0 { Err(format!("{lost} things did not fit and are lost")) } else { Ok(()) };
    if let Err(why) = send_parts(target, "traces", &mut spans, patience, encode_spans) {
        result = Err(why);
    }
    if let Err(why) = send_parts(target, "logs", &mut lines, patience, encode_lines) {
        result = Err(why);
    }
    // What can go later is in front of what came meanwhile.
    if !spans.is_empty() || !lines.is_empty() {
        let mut waiting = lock(&WAITING);
        spans.append(&mut waiting.spans);
        lines.append(&mut waiting.lines);
        (waiting.spans, waiting.lines) = (spans, lines);
    }
    if numbers {
        let times = lock(&TIMES).clone().unwrap_or_default();
        if !times.is_empty()
            && let Err(failed) = target.send("metrics", &encode_times(&target.who, target.start, &times), patience)
        {
            // The next ones count these too.
            result = Err(failed.why);
        }
    }
    result
}

/// Sends them, and leaves in `all` what must go again later.
fn send_parts<T>(
    target: &Target,
    what: &str,
    all: &mut Vec<T>,
    patience: Duration,
    encode: fn(&[u8], &[T]) -> Vec<u8>,
) -> Result<(), String> {
    while !all.is_empty() {
        let count = all.len().min(MAX_AT_ONCE);
        match target.send(what, &encode(&target.who, &all[..count]), patience) {
            Err(failed) if failed.again => return Err(failed.why),
            Err(failed) => {
                all.clear();
                return Err(failed.why);
            }
            Ok(()) => drop(all.drain(..count)),
        }
    }
    Ok(())
}

// ----------------------------------------------------------------------
// Protocol Buffers. The numbers are from github.com/open-telemetry/opentelemetry-proto
// ----------------------------------------------------------------------

fn varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn whole(out: &mut Vec<u8>, field: u64, n: u64) {
    varint(out, field << 3);
    varint(out, n);
}

fn fixed(out: &mut Vec<u8>, field: u64, n: u64) {
    varint(out, field << 3 | 1);
    out.extend_from_slice(&n.to_le_bytes());
}

/// Bytes, a text, or a message inside this one.
fn message(out: &mut Vec<u8>, field: u64, bytes: &[u8]) {
    varint(out, field << 3 | 2);
    varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn nanos(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |t| t.as_nanos() as u64)
}

/// `KeyValue`
fn pair(name: &str, value: &Json) -> Vec<u8> {
    let mut any = Vec::new();
    match value {
        Json::Bool(b) => whole(&mut any, 2, (*b).into()),
        Json::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => whole(&mut any, 3, *n as i64 as u64),
        Json::Number(n) => fixed(&mut any, 4, n.to_bits()),
        Json::String(s) => message(&mut any, 1, s.as_bytes()),
        other => message(&mut any, 1, other.to_string().as_bytes()),
    }
    let mut out = Vec::new();
    message(&mut out, 1, name.as_bytes());
    message(&mut out, 2, &any);
    out
}

/// The same around all three: who sends it, what made it, and the things themselves.
fn wrap(who: &[u8], items: impl Iterator<Item = Vec<u8>>) -> Vec<u8> {
    let mut scope = Vec::new();
    let mut maker = Vec::new();
    message(&mut maker, 1, b"marteko");
    message(&mut maker, 2, env!("CARGO_PKG_VERSION").as_bytes());
    message(&mut scope, 1, &maker);
    items.for_each(|item| message(&mut scope, 2, &item));
    let mut resource = Vec::new();
    message(&mut resource, 1, who);
    message(&mut resource, 2, &scope);
    let mut out = Vec::new();
    message(&mut out, 1, &resource);
    out
}

fn encode_spans(who: &[u8], spans: &[Done]) -> Vec<u8> {
    wrap(who, spans.iter().map(|span| {
        let mut out = Vec::new();
        message(&mut out, 1, &span.place.trace.to_be_bytes());
        message(&mut out, 2, &span.place.span.to_be_bytes());
        if span.parent != 0 {
            message(&mut out, 4, &span.parent.to_be_bytes());
        }
        message(&mut out, 5, span.name.as_bytes());
        whole(&mut out, 6, span.kind as u64);
        fixed(&mut out, 7, nanos(span.start));
        fixed(&mut out, 8, nanos(span.end));
        span.values.iter().for_each(|(name, value)| message(&mut out, 9, &pair(name, value)));
        if span.failed {
            let mut status = Vec::new();
            whole(&mut status, 3, 2);
            message(&mut out, 15, &status);
        }
        out
    }))
}

fn encode_lines(who: &[u8], lines: &[Record]) -> Vec<u8> {
    wrap(who, lines.iter().map(|line| {
        let mut out = Vec::new();
        fixed(&mut out, 1, nanos(line.time));
        let (number, name) = match line.level {
            Level::Info => (9, "INFO"),
            Level::Warning => (13, "WARN"),
            Level::Error => (17, "ERROR"),
        };
        whole(&mut out, 2, number);
        message(&mut out, 3, name.as_bytes());
        let mut body = Vec::new();
        message(&mut body, 1, line.text.as_bytes());
        message(&mut out, 5, &body);
        line.values.iter().for_each(|(name, value)| message(&mut out, 6, &pair(name, value)));
        if let Some(Place { trace, span, .. }) = line.place {
            message(&mut out, 9, &trace.to_be_bytes());
            message(&mut out, 10, &span.to_be_bytes());
        }
        fixed(&mut out, 11, nanos(line.time));
        out
    }))
}

/// Two histograms: requests to this server, and to others.
fn encode_times(who: &[u8], start: SystemTime, times: &HashMap<Who, Times>) -> Vec<u8> {
    let now = nanos(SystemTime::now());
    let sides = [
        (Side::Server, "http.server.request.duration", "http.route"),
        (Side::Client, "http.client.request.duration", "server.address"),
    ];
    wrap(who, sides.into_iter().filter_map(|(side, name, called)| {
        let mut points = Vec::new();
        for ((_, method, at, status), one) in times.iter().filter(|((s, ..), _)| *s == side) {
            let mut point = Vec::new();
            fixed(&mut point, 2, nanos(start));
            fixed(&mut point, 3, now);
            fixed(&mut point, 4, one.counts.iter().sum());
            fixed(&mut point, 5, one.seconds.to_bits());
            let counts: Vec<u8> = one.counts.iter().flat_map(|c| c.to_le_bytes()).collect();
            message(&mut point, 6, &counts);
            let bounds: Vec<u8> = BOUNDS.iter().flat_map(|b| b.to_le_bytes()).collect();
            message(&mut point, 7, &bounds);
            message(&mut point, 9, &pair("http.request.method", &(*method).into()));
            if !at.is_empty() {
                message(&mut point, 9, &pair(called, &at.into()));
            }
            if *status != 0 {
                message(&mut point, 9, &pair("http.response.status_code", &(*status).into()));
            }
            message(&mut points, 1, &point);
        }
        if points.is_empty() {
            return None;
        }
        // Everything since the start, not since the last time.
        whole(&mut points, 2, 2);
        let mut out = Vec::new();
        message(&mut out, 1, name.as_bytes());
        message(&mut out, 3, b"s");
        message(&mut out, 9, &points);
        Some(out)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(env: &[(&str, &str)]) -> Result<Option<Target>, String> {
        Target::read("Shop", |name| env.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string()))
    }

    const HERE: (&str, &str) = ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://localhost:4318/");

    #[test]
    fn reads_the_environment() {
        assert!(read(&[]).unwrap().is_none());
        assert!(read(&[HERE, ("OTEL_SDK_DISABLED", "true")]).unwrap().is_none());
        let target = read(&[HERE, ("OTEL_EXPORTER_OTLP_HEADERS", "api-key=a%20b, x=y=z")]).unwrap().unwrap();
        assert_eq!(target.endpoint, "http://localhost:4318");
        assert_eq!(target.headers, [("api-key".into(), "a b".into()), ("x".into(), "y=z".into())]);
        let who = |env| String::from_utf8_lossy(&read(env).unwrap().unwrap().who).into_owned();
        assert!(who(&[HERE]).contains("Shop"));
        assert!(who(&[HERE, ("OTEL_SERVICE_NAME", "pens")]).contains("pens"));
        let both = [HERE, ("OTEL_RESOURCE_ATTRIBUTES", "service.name=pens,team=a")];
        assert!(who(&both).contains("pens") && !who(&both).contains("Shop"));
        let grpc = read(&[HERE, ("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc")]).unwrap_err();
        assert!(grpc.contains("4318"), "{grpc}");
        assert!(read(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "localhost:4318")]).is_err());
    }

    #[test]
    fn sends_a_part() {
        let part = |arg| read(&[HERE, ("OTEL_TRACES_SAMPLER", "parentbased_traceidratio"), ("OTEL_TRACES_SAMPLER_ARG", arg)]);
        assert_eq!(part("0.25").unwrap().unwrap().part, 0.25);
        assert!(part("2").is_err());
        assert!(chosen(u128::MAX, 1.0) && !chosen(u128::MAX, 0.99));
        assert!(!chosen(0, 0.0) && chosen(0, 0.01));
    }

    #[test]
    fn writes_the_protocol() {
        let mut out = Vec::new();
        whole(&mut out, 1, 150);
        message(&mut out, 2, b"testing");
        // The examples of protobuf.dev
        assert_eq!(out, [&[0x08, 0x96, 0x01, 0x12, 0x07][..], b"testing"].concat());
        assert_eq!(pair("a", &Json::Bool(true)), [0x0a, 1, b'a', 0x12, 2, 0x10, 1]);
        // -1 takes ten bytes.
        assert_eq!(pair("a", &Json::Number(-1.0)).len(), 3 + 2 + 1 + 10);
    }

    #[test]
    fn counts_in_groups() {
        measure(Kind::Server, "GET", "/count", 200, Duration::from_millis(5));
        measure(Kind::Server, "GET", "/count", 200, Duration::from_millis(6));
        measure(Kind::Server, "GET", "/count", 200, Duration::from_secs(60));
        let times = lock(&TIMES).clone().unwrap();
        let one = &times[&(Side::Server, "GET", "/count".to_string(), 200)];
        assert_eq!((one.counts[0], one.counts[1], one.counts[14]), (1, 1, 1));
    }
}
