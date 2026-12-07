//! What the server is doing, and how long it takes: OpenTelemetry without any code.
//!
//! Every request has a [`Place`], so a line in the log says where it comes from. With
//! `OTEL_EXPORTER_OTLP_ENDPOINT`, every request also becomes a trace: the request, the
//! actions in it, what they ask the database and other servers. `otlp.rs` sends those.

#![cfg_attr(not(feature = "telemetry"), allow(dead_code))]

use std::cell::Cell;
use std::fmt::{self, Display};
use std::hash::{BuildHasher, RandomState};
use std::time::{Instant, SystemTime};

use blast::json::Json;

use crate::http::Request;
use crate::log::{self, Level, Record};

/// What a thread or fiber works on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    /// "POST". Empty for work that starts by itself.
    pub method: &'static str,
    /// `/orders/{order}`, or the name of an `every` block. Empty: not known yet.
    pub route: &'static str,
    pub trace: u128,
    pub span: u64,
    /// This trace is sent.
    pub sampled: bool,
}

impl Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let space = if self.method.is_empty() || self.route.is_empty() { "" } else { " " };
        write!(f, "{}{space}{}", self.method, self.route)
    }
}

thread_local! {
    static NOW: Cell<Option<Place>> = const { Cell::new(None) };
    static RANDOM: Cell<u64> = const { Cell::new(0) };
}

pub(crate) fn now() -> Option<Place> {
    NOW.get()
}

/// For `together.rs`: this thread goes on with something else.
pub(crate) fn swap(place: Option<Place>) -> Option<Place> {
    NOW.replace(place)
}

/// Is there anyone to send it to?
fn sends() -> bool {
    #[cfg(feature = "telemetry")]
    return crate::otlp::is_on();
    #[cfg(not(feature = "telemetry"))]
    false
}

/// A number that nobody else has. Not for secrets.
fn id() -> u64 {
    RANDOM.with(|random| {
        if random.get() == 0 {
            // Every `RandomState` is another one.
            random.set(RandomState::new().hash_one(SystemTime::now()));
        }
        // SplitMix64
        random.set(random.get().wrapping_add(0x9e37_79b9_7f4a_7c15));
        let mut z = random.get();
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        // 0 means that there is none.
        (z ^ (z >> 31)).max(1)
    })
}

/// Who asked for this: another server that traces too.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parent {
    trace: u128,
    span: u64,
    sampled: bool,
}

impl Parent {
    /// The header `traceparent`: `00-<trace>-<span>-01`.
    pub(crate) fn read(text: &str) -> Option<Parent> {
        let mut parts = text.trim().split('-');
        let mut hex = |length: usize| {
            let part = parts.next().filter(|p| p.len() == length)?;
            let good = part.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            u128::from_str_radix(part, 16).ok().filter(|_| good)
        };
        let version = hex(2)?;
        let (trace, span, flags) = (hex(32)?, hex(16)? as u64, hex(2)?);
        let good = version != 0xff && trace != 0 && span != 0;
        good.then_some(Parent { trace, span, sampled: flags & 1 == 1 })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    /// Work inside the server.
    Inside = 1,
    /// A request to this server.
    Server = 2,
    /// A question to another one, or to the database.
    Client = 3,
}

/// Work that is done, ready to send.
pub(crate) struct Done {
    pub place: Place,
    /// 0: nobody.
    pub parent: u64,
    pub name: String,
    pub kind: Kind,
    pub start: SystemTime,
    pub end: SystemTime,
    pub values: Vec<(&'static str, Json)>,
    pub failed: bool,
}

/// Work that is a part of a trace, for as long as this lives. Without anyone to send it
/// to, it does nothing.
pub struct Span(Option<Open>);

struct Open {
    before: Place,
    here: Place,
    name: String,
    kind: Kind,
    start: SystemTime,
    since: Instant,
    values: Vec<(&'static str, Json)>,
    failed: bool,
}

impl Span {
    fn open(kind: Kind, name: impl FnOnce() -> String) -> Span {
        let Some(before) = NOW.get().filter(|p| p.sampled) else {
            return Span(None);
        };
        let here = Place { span: id(), ..before };
        NOW.set(Some(here));
        Span(Some(Open {
            before,
            here,
            name: name(),
            kind,
            start: SystemTime::now(),
            since: Instant::now(),
            values: Vec::new(),
            failed: false,
        }))
    }

    fn value(&mut self, name: &'static str, value: impl Into<Json>) {
        if let Some(open) = &mut self.0 {
            open.values.push((name, value.into()));
        }
    }

    /// The header that tells the other server which trace this is.
    #[cfg(any(feature = "outside", test))]
    pub(crate) fn header(&self) -> Option<String> {
        let here = self.0.as_ref()?.here;
        Some(format!("00-{:032x}-{:016x}-01", here.trace, here.span))
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some(open) = self.0.take() else { return };
        NOW.set(Some(open.before));
        keep(Done {
            place: open.here,
            parent: open.before.span,
            name: open.name,
            kind: open.kind,
            start: open.start,
            end: open.start + open.since.elapsed(),
            values: open.values,
            failed: open.failed || std::thread::panicking(),
        });
    }
}

fn keep(done: Done) {
    #[cfg(feature = "telemetry")]
    crate::otlp::keep_span(done);
    #[cfg(not(feature = "telemetry"))]
    drop(done);
}

/// `action SendMessage`
pub fn span(action: &'static str) -> Span {
    Span::open(Kind::Inside, || action.into())
}

/// A question to the database. The values are not in its text.
#[cfg(any(windows, feature = "database"))]
pub(crate) fn database(sql: &'static str) -> Span {
    let mut span = Span::open(Kind::Client, || name_of(sql));
    span.value("db.system.name", "sqlite");
    span.value("db.query.text", sql);
    span
}

/// `SELECT messages`
#[cfg(any(windows, feature = "database"))]
fn name_of(sql: &str) -> String {
    let verb = sql.split_whitespace().next().unwrap_or("SQL");
    let start = ["FROM \"", "INTO \"", "UPDATE \""].iter().filter_map(|w| Some(sql.find(w)? + w.len())).min();
    let table = start.and_then(|at| sql[at..].split('"').next());
    table.map_or(verb.into(), |table| format!("{verb} {table}"))
}

/// A question to another server.
#[cfg(feature = "outside")]
pub(crate) struct Outside {
    pub span: Span,
    since: Option<Instant>,
    method: &'static str,
    who: String,
}

#[cfg(feature = "outside")]
pub(crate) fn outside(method: &'static str, who: &str) -> Outside {
    let mut span = Span::open(Kind::Client, || format!("{method} {who}"));
    span.value("http.request.method", method);
    span.value("server.address", who);
    Outside { span, since: sends().then(Instant::now), method, who: who.into() }
}

#[cfg(feature = "outside")]
impl Outside {
    /// `None`: there was no answer.
    pub fn done(mut self, status: Option<u16>) {
        if let Some(status) = status {
            self.span.value("http.response.status_code", status);
        }
        if let Some(open) = &mut self.span.0 {
            open.failed = status.is_none_or(|s| s >= 400);
        }
        #[cfg(feature = "telemetry")]
        if let Some(since) = self.since {
            crate::otlp::measure(Kind::Client, self.method, &self.who, status.unwrap_or(0), since.elapsed());
        }
    }
}

/// A request that is being answered.
pub(crate) struct Watch {
    /// `None`: nobody wants to know.
    since: Option<(SystemTime, Instant)>,
    parent: u64,
}

pub(crate) fn request(request: &Request) -> Watch {
    let sends = sends();
    let parent = request.parent.filter(|_| sends);
    let trace = parent.map_or_else(|| u128::from(id()) << 64 | u128::from(id()), |p| p.trace);
    let sampled = sends && parent.map_or_else(|| is_chosen(trace), |p| p.sampled);
    NOW.set(Some(Place { method: known(&request.method), route: "", trace, span: id(), sampled }));
    Watch {
        since: (sends || log::shows(Level::Info)).then(|| (SystemTime::now(), Instant::now())),
        parent: parent.map_or(0, |p| p.span),
    }
}

/// Not every trace has to be sent: see `OTEL_TRACES_SAMPLER`.
fn is_chosen(trace: u128) -> bool {
    #[cfg(feature = "telemetry")]
    return crate::otlp::is_chosen(trace);
    #[cfg(not(feature = "telemetry"))]
    {
        let _ = trace;
        false
    }
}

/// Anyone can make up a method, and every one of them would be counted.
fn known(method: &str) -> &'static str {
    const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
    METHODS.into_iter().find(|m| *m == method).unwrap_or("_OTHER")
}

/// This answer is for the request.
pub(crate) fn found(route: &'static str) {
    if let Some(place) = NOW.get() {
        NOW.set(Some(Place { route, ..place }));
    }
}

impl Watch {
    pub fn done(self, request: &Request, status: u16) {
        let place = NOW.take();
        let (Some((start, since)), Some(place)) = (self.since, place) else { return };
        let time = since.elapsed();
        let level = if status >= 500 { Level::Error } else { Level::Info };
        if log::shows(level) {
            let ms = (time.as_secs_f64() * 100_000.0).round() / 100.0;
            log::add(Record {
                time: SystemTime::now(),
                level,
                text: format!("{} {}  {status}  {ms} ms", place.method, request.path),
                values: vec![
                    ("method", place.method.into()),
                    ("path", request.path.as_str().into()),
                    ("status", status.into()),
                    ("ms", Json::Number(ms)),
                ],
                place: Some(place),
                request: true,
            });
        }
        #[cfg(feature = "telemetry")]
        if sends() {
            crate::otlp::measure(Kind::Server, place.method, place.route, status, time);
        }
        if place.sampled {
            let mut values = vec![
                ("http.request.method", place.method.into()),
                ("url.path", request.path.as_str().into()),
                ("url.scheme", if request.https { "https" } else { "http" }.into()),
                ("http.response.status_code", status.into()),
            ];
            if !place.route.is_empty() {
                values.push(("http.route", place.route.into()));
            }
            keep(Done {
                place,
                parent: self.parent,
                name: place.to_string(),
                kind: Kind::Server,
                start,
                end: start + time,
                values,
                failed: status >= 500,
            });
        }
    }
}

/// An `every` block is a trace of its own.
pub(crate) fn job(name: &'static str, run: impl FnOnce() -> bool) {
    let trace = u128::from(id()) << 64 | u128::from(id());
    let place = Place { method: "", route: name, trace, span: id(), sampled: sends() && is_chosen(trace) };
    NOW.set(Some(place));
    let (start, since) = (SystemTime::now(), Instant::now());
    let worked = run();
    NOW.set(None);
    if place.sampled {
        let end = start + since.elapsed();
        let name = name.into();
        keep(Done { place, parent: 0, name, kind: Kind::Inside, start, end, values: vec![], failed: !worked });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_who_asked() {
        let good = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        let parent = Parent::read(good).unwrap();
        assert_eq!(parent.trace, 0x4bf9_2f35_77b3_4da6_a3ce_929d_0e0e_4736);
        assert_eq!((parent.span, parent.sampled), (0x00f0_67aa_0ba9_02b7, true));
        assert!(!Parent::read(&good.replace("-01", "-00")).unwrap().sampled);
        // A newer version can have more at the end.
        assert!(Parent::read(&format!("{}-more", good.replacen("00", "01", 1))).is_some());
        for wrong in ["", "00", &good[1..], &good.replacen("00", "ff", 1), &good.replace('a', "A"), &good.replace('b', "+")] {
            assert_eq!(Parent::read(wrong), None, "{wrong}");
        }
        let nobody = format!("00-{}-00f067aa0ba902b7-01", "0".repeat(32));
        assert_eq!(Parent::read(&nobody), None);
    }

    #[test]
    fn every_id_is_new() {
        let ids: std::collections::HashSet<u64> = (0..10_000).map(|_| id()).collect();
        assert_eq!(ids.len(), 10_000);
    }

    #[test]
    fn a_part_belongs_to_what_is_around_it() {
        let outer = Place { method: "GET", route: "/x", trace: 1, span: 2, sampled: true };
        swap(Some(outer));
        {
            let one = span("One");
            let inside = now().unwrap();
            assert_eq!((inside.trace, inside.route), (1, "/x"));
            assert_ne!(inside.span, 2);
            assert!(one.header().unwrap().contains(&format!("{:016x}", inside.span)));
        }
        assert_eq!(now(), Some(outer));
        // Nobody wants to know.
        swap(Some(Place { sampled: false, ..outer }));
        assert_eq!(span("Two").header(), None);
        swap(None);
    }

    #[test]
    #[cfg(any(windows, feature = "database"))]
    fn names_of_questions() {
        assert_eq!(name_of("SELECT \"id\" FROM \"messages\" WHERE \"id\" = ?"), "SELECT messages");
        assert_eq!(name_of("INSERT INTO \"users\" (\"id\") VALUES (?)"), "INSERT users");
        assert_eq!(name_of("UPDATE \"users\" SET \"name\" = ?"), "UPDATE users");
        assert_eq!(name_of("COMMIT"), "COMMIT");
    }
}
