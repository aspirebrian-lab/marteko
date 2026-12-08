//! `log "Order {id of order} is paid"`: what happens on the server.
//!
//! Whoever logs something only puts it in a row. One thread writes it, so an answer does
//! not wait for the screen or the disk. `MARTEKO_LOG=warning` shows only what is at least
//! that bad, and `MARTEKO_LOG_FORMAT=json` is for a cloud that reads along.

use std::fmt::{Arguments, Write as _};
use std::io::Write;
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use marteko::json::Json;

use crate::trace::{self, Place};

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub enum Level {
    Info,
    Warning,
    Error,
}

impl Level {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warning => "warning",
            Level::Error => "error",
        }
    }
}

/// One line.
#[derive(Clone)]
pub(crate) struct Record {
    pub time: SystemTime,
    pub level: Level,
    pub text: String,
    /// What was between `{` and `}`, by name.
    pub values: Vec<(&'static str, Json)>,
    /// What the server was doing.
    pub place: Option<Place>,
    /// The text says already which request it is.
    pub request: bool,
}

/// More lines than this do not wait: then whoever logs waits.
const MAX_WAITING: usize = 10_000;

/// `None`: show nothing.
static FROM: LazyLock<Option<Level>> = LazyLock::new(|| {
    let wanted = std::env::var("MARTEKO_LOG").unwrap_or_default();
    read_level(&wanted).unwrap_or_else(|| {
        eprintln!("MARTEKO_LOG is \"{wanted}\", and it can be info, warning, error or off. This shows everything.");
        Some(Level::Info)
    })
});

static JSON: LazyLock<bool> =
    LazyLock::new(|| std::env::var("MARTEKO_LOG_FORMAT").is_ok_and(|f| f.eq_ignore_ascii_case("json")));

fn read_level(text: &str) -> Option<Option<Level>> {
    Some(match text.trim().to_ascii_lowercase().as_str() {
        "" | "info" => Some(Level::Info),
        "warning" => Some(Level::Warning),
        "error" => Some(Level::Error),
        "off" => None,
        _ => return None,
    })
}

/// Does anyone want to see this?
pub(crate) fn shows(level: Level) -> bool {
    FROM.is_some_and(|from| level >= from)
}

pub(crate) fn as_json() -> bool {
    *JSON
}

/// A value in a line that can be searched for.
pub trait Value {
    fn json(&self) -> Json;
}

macro_rules! values {
    ($($t:ty => |$v:ident| $json:expr),*) => {
        $(impl Value for $t {
            fn json(&self) -> Json {
                let $v = self;
                $json
            }
        })*
    };
}

values!(
    i64 => |v| Json::Number(*v as f64),
    u64 => |v| Json::Number(*v as f64),
    f64 => |v| if v.is_finite() { Json::Number(*v) } else { Json::from(v.to_string()) },
    bool => |v| Json::Bool(*v),
    String => |v| Json::String(v.clone())
);

/// `log warning "Only {left} pens left"`
pub fn log(level: Level, text: Arguments, values: &[(&'static str, &dyn Value)]) {
    if shows(level) {
        let values = values.iter().map(|(name, value)| (*name, value.json())).collect();
        add(Record {
            time: SystemTime::now(),
            level,
            text: text.to_string(),
            values,
            place: trace::now(),
            request: false,
        });
    }
}

/// The same in a test, which shows nothing.
pub fn no_log(_: Level, _: Arguments, _: &[(&'static str, &dyn Value)]) {}

#[cfg(any(feature = "outside", feature = "telemetry", feature = "own-azure"))]
pub(crate) fn warning(text: Arguments) {
    log(Level::Warning, text, &[]);
}

pub(crate) fn error(text: Arguments) {
    log(Level::Error, text, &[]);
}

/// A bug in an answer: says what and where, as a line like any other.
pub(crate) fn show_panics() {
    std::panic::set_hook(Box::new(|info| {
        let text = info.payload_as_str().unwrap_or("something went wrong");
        let place = info.location().map_or(String::new(), |l| format!(" ({}, line {})", l.file(), l.line()));
        error(format_args!("{text}{place}"));
    }));
}

// ----------------------------------------------------------------------
// The thread that writes
// ----------------------------------------------------------------------

#[derive(Default)]
struct Row {
    waiting: Vec<Record>,
    /// The thread is writing what it took.
    busy: bool,
    /// Could it start?
    runs: Option<bool>,
}

static ROW: Mutex<Row> = Mutex::new(Row { waiting: Vec::new(), busy: false, runs: None });
/// There is something to write.
static MORE: Condvar = Condvar::new();
/// Something was written.
static DONE: Condvar = Condvar::new();

fn row() -> MutexGuard<'static, Row> {
    ROW.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn add(record: Record) {
    let mut row = row();
    let runs = *row.runs.get_or_insert_with(|| {
        std::thread::Builder::new().name("log".into()).spawn(write_all).is_ok()
    });
    if !runs {
        drop(row);
        return write(&[record], &mut String::new());
    }
    while row.waiting.len() >= MAX_WAITING {
        row = DONE.wait(row).unwrap_or_else(PoisonError::into_inner);
    }
    row.waiting.push(record);
    // It looks itself when it is done with the others.
    let first = row.waiting.len() == 1 && !row.busy;
    drop(row);
    if first {
        MORE.notify_one();
    }
}

fn write_all() {
    let mut lines = Vec::new();
    let mut out = String::new();
    let mut now = row();
    loop {
        while now.waiting.is_empty() {
            now = MORE.wait(now).unwrap_or_else(PoisonError::into_inner);
        }
        std::mem::swap(&mut now.waiting, &mut lines);
        now.busy = true;
        drop(now);
        DONE.notify_all();
        write(&lines, &mut out);
        #[cfg(feature = "telemetry")]
        crate::otlp::keep_lines(&mut lines);
        lines.clear();
        now = row();
        now.busy = false;
        DONE.notify_all();
    }
}

fn write(lines: &[Record], out: &mut String) {
    if cfg!(test) {
        return;
    }
    out.clear();
    for line in lines {
        if as_json() { line.json(out) } else { line.plain(out, crate::clock::local_time().1) }
    }
    // Nobody listens any more: that is no reason to stop.
    let mut screen = std::io::stdout().lock();
    let _ = screen.write_all(out.as_bytes()).and_then(|()| screen.flush());
}

/// Waits until everything is written, before the server stops.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn flush() {
    let until = std::time::Instant::now() + Duration::from_secs(2);
    let mut now = row();
    while !now.waiting.is_empty() || now.busy {
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return;
        }
        now = DONE.wait_timeout(now, left).unwrap_or_else(PoisonError::into_inner).0;
    }
}

impl Record {
    /// `14:02:11  warning  Only 3 pens left  (POST /orders)`
    fn plain(&self, out: &mut String, second: u32) {
        let (h, m, s) = (second / 3600, second / 60 % 60, second % 60);
        let _ = write!(out, "{h:02}:{m:02}:{s:02}  {:<7}  ", self.level.name());
        // What a visitor sends can be in it. It must not look like another line, or
        // change the screen.
        for c in self.text.trim_end().chars() {
            match c {
                '\n' => out.push_str("\n                   "),
                '\t' => out.push(' '),
                c if c.is_control() => {}
                c => out.push(c),
            }
        }
        if let Some(place) = self.place.filter(|_| !self.request) {
            let _ = write!(out, "  ({place})");
        }
        out.push('\n');
    }

    fn json(&self, out: &mut String) {
        let mut fields = vec![
            ("time", Json::from(utc(self.time))),
            ("level", self.level.name().into()),
            ("message", self.text.as_str().into()),
        ];
        if let Some(place) = self.place {
            fields.push(("request", place.to_string().into()));
            fields.push(("trace_id", format!("{:032x}", place.trace).into()));
            fields.push(("span_id", format!("{:016x}", place.span).into()));
        }
        if !self.values.is_empty() {
            fields.push(("values", Json::object(self.values.iter().cloned())));
        }
        let _ = writeln!(out, "{}", Json::object(fields));
    }
}

/// `2026-12-07T14:02:11.123Z`
fn utc(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (days, second) = (since.as_secs() / 86_400, since.as_secs() % 86_400);
    // Years that start in March, so a leap day is the last one. An era is 400 years.
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = era * 400 + year + u64::from(month <= 2);
    let (h, m, s) = (second / 3600, second / 60 % 60, second % 60);
    format!("{year:04}-{month:02}-{date:02}T{h:02}:{m:02}:{s:02}.{:03}Z", since.subsec_millis())
}

/// `Mon, 07 Dec 2026 14:02:11 GMT`, as HTTP writes it.
#[cfg(feature = "own-azure")]
pub(crate) fn web_date(time: SystemTime) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() / 86_400;
    let text = utc(time);
    let month: usize = text[5..7].parse().expect("it is a number");
    format!("{}, {} {} {} {} GMT", DAYS[days as usize % 7], &text[8..10], MONTHS[month - 1], &text[..4], &text[11..19])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(text: &str) -> Record {
        Record {
            time: UNIX_EPOCH + Duration::from_millis(1_709_210_096_789),
            level: Level::Warning,
            text: text.into(),
            values: vec![("left", 3i64.json()), ("order.name", "a \"pen\"".to_string().json())],
            place: Some(Place { method: "POST", route: "/orders", trace: 10, span: 11, sampled: true }),
            request: false,
        }
    }

    #[test]
    fn levels() {
        assert_eq!(read_level(""), Some(Some(Level::Info)));
        assert_eq!(read_level(" Warning"), Some(Some(Level::Warning)));
        assert_eq!(read_level("off"), Some(None));
        assert_eq!(read_level("loud"), None);
        assert!(Level::Error > Level::Warning && Level::Warning > Level::Info);
    }

    #[test]
    fn plain_lines() {
        let mut out = String::new();
        record("Only 3 left").plain(&mut out, 14 * 3600 + 2 * 60 + 11);
        assert_eq!(out, "14:02:11  warning  Only 3 left  (POST /orders)\n");

        // A visitor cannot make a line of their own, or colours.
        out.clear();
        record("a\r\n14:02:11  error  b\u{1b}[31m").plain(&mut out, 0);
        assert_eq!(out, "00:00:00  warning  a\n                   14:02:11  error  b[31m  (POST /orders)\n");
    }

    #[test]
    fn json_lines() {
        let mut out = String::new();
        record("a\nb").json(&mut out);
        assert_eq!(
            out,
            "{\"time\":\"2024-02-29T12:34:56.789Z\",\"level\":\"warning\",\"message\":\"a\\nb\",\"request\":\"POST /orders\",\"trace_id\":\"0000000000000000000000000000000a\",\"span_id\":\"000000000000000b\",\"values\":{\"left\":3,\"order.name\":\"a \\\"pen\\\"\"}}\n"
        );
    }

    #[test]
    fn dates() {
        let at = |seconds| utc(UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00.000Z");
        assert_eq!(at(1_798_761_599), "2026-12-31T23:59:59.000Z");
        assert_eq!(at(1_798_761_600), "2027-01-01T00:00:00.000Z");
        #[cfg(feature = "own-azure")]
        assert_eq!(web_date(UNIX_EPOCH + Duration::from_secs(1_798_761_599)), "Thu, 31 Dec 2026 23:59:59 GMT");
    }
}
