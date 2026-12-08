//! HTTP/1.1, the other way around: asks another server something.
//!
//! This reads like code that waits, and on Windows it does not keep a thread busy
//! meanwhile: see `wire.rs`. Connections stay open, so the second question to a server is
//! fast.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::fmt::{self, Display, Write as _};
use std::io::{self, ErrorKind};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use rustls::ClientConfig;

use crate::http::{decode, end_of_head};
use crate::wire::{self, base64, elsewhere, lock};

/// More than this is not read.
pub(crate) const MAX_REPLY: usize = 16 * 1024 * 1024;
const MAX_HEAD: usize = 64 * 1024;
const MAX_LINE: usize = 4 * 1024;
/// A connection that waits for the next question keeps at most this much memory.
const KEEP_SPACE: usize = 16 * 1024;
/// How long a connection stays open for the next question.
const KEEP_OPEN: Duration = Duration::from_secs(30);

/// One question.
pub(crate) struct Ask<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: Vec<(&'a str, &'a str)>,
    /// What kind of thing it sends, and the thing.
    pub body: Option<(&'a str, &'a [u8])>,
    /// When it must be done.
    pub until: Instant,
    /// How long it may take to reach the other server.
    pub patience: Duration,
    /// How often it goes to another address when the other server says so. Only for GET.
    pub redirects: usize,
    /// More than this many bytes are not read.
    pub most: usize,
    /// Goes through the proxy that the environment names.
    pub far: bool,
}

/// What came back.
#[derive(Debug)]
pub(crate) struct Came {
    pub status: u16,
    /// The other side says that it is JSON.
    #[cfg_attr(not(feature = "outside"), allow(dead_code))]
    pub json: bool,
    #[cfg_attr(not(any(feature = "outside", feature = "azure")), allow(dead_code))]
    pub body: Vec<u8>,
    location: Option<String>,
}

#[cfg_attr(not(any(feature = "outside", feature = "azure")), allow(dead_code))]
impl Came {
    pub fn text(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.body)
    }
}

#[derive(Debug)]
pub(crate) enum Problem {
    TooLate,
    TooMuch,
    /// The address is not right.
    Address,
    /// A header is not right.
    Header,
    Network(io::Error),
    /// The certificate is wrong, or this is not HTTP. Not for visitors.
    Strange(String),
}

impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Problem {
        match e.kind() {
            ErrorKind::TimedOut | ErrorKind::WouldBlock => Problem::TooLate,
            ErrorKind::InvalidData => Problem::Strange(e.to_string()),
            _ => Problem::Network(e),
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Problem::TooLate => f.write_str("it takes too long"),
            Problem::TooMuch => f.write_str("it gives more than 16 MB back"),
            Problem::Address => f.write_str("the address is not right"),
            Problem::Header => f.write_str("a header is not right"),
            Problem::Network(e) => e.fmt(f),
            Problem::Strange(what) => f.write_str(what),
        }
    }
}

fn strange<T>(what: impl Into<String>) -> Result<T, Problem> {
    Err(Problem::Strange(what.into()))
}

// ----------------------------------------------------------------------
// Addresses
// ----------------------------------------------------------------------

/// `https://me:pw@api.shop.com:8443/items?x=1`, in parts.
#[derive(Debug)]
struct Address<'a> {
    https: bool,
    /// Up to the path: the connections to this one can be used again.
    server: &'a str,
    /// `me:pw`
    login: Option<&'a str>,
    /// `api.shop.com:8443`, for the other server.
    named: &'a str,
    host: &'a str,
    port: u16,
    /// `/items?x=1`
    target: Cow<'a, str>,
}

impl<'a> Address<'a> {
    fn read(url: &'a str) -> Option<Address<'a>> {
        let (https, start) = if url.starts_with("https://") { (true, 8) } else { (false, 7) };
        if !https && !url.starts_with("http://") {
            return None;
        }
        let end = url[start..].find(['/', '?', '#']).map_or(url.len(), |at| start + at);
        let (login, named) = match url[start..end].rsplit_once('@') {
            Some((login, named)) => (Some(login), named),
            None => (None, &url[start..end]),
        };
        // `[::1]:8080` has more than one `:`.
        let (host, port) = match named.strip_prefix('[') {
            Some(v6) => v6.split_once(']')?,
            None => named.split_at(named.find(':').unwrap_or(named.len())),
        };
        let port = match port {
            "" if https => 443,
            "" => 80,
            port => {
                let digits = port.strip_prefix(':')?;
                digits.parse().ok().filter(|_| digits.bytes().all(|b| b.is_ascii_digit()))?
            }
        };
        let fits = |b: u8| b.is_ascii_alphanumeric() || b"-._:%".contains(&b);
        if host.is_empty() || !host.bytes().all(fits) {
            return None;
        }
        // Whatever is after the `#` stays here.
        let target = url[end..].split('#').next().unwrap_or_default();
        // A space or a new line would end the question too early.
        if target.bytes().any(|b| b <= b' ' || b == 0x7f) {
            return None;
        }
        let mut target = if target.is_ascii() {
            Cow::Borrowed(target)
        } else {
            let code = |b: u8| if b.is_ascii() { char::from(b).to_string() } else { format!("%{b:02X}") };
            target.bytes().map(code).collect()
        };
        if !target.starts_with('/') {
            target.to_mut().insert(0, '/');
        }
        Some(Address { https, server: &url[..end], login, named, host, port, target })
    }
}

/// Where `Location: to` goes, from this address. `None`: it must not go there.
fn follow(url: &str, to: &str) -> Option<String> {
    let from = Address::read(url)?;
    let server = format!("{}://{}", if from.https { "https" } else { "http" }, from.named);
    let path = from.target.split('?').next().unwrap_or_default();
    let next = if to.starts_with("https://") || to.starts_with("http://") {
        to.to_string()
    } else if to.starts_with("//") {
        format!("{}{to}", if from.https { "https:" } else { "http:" })
    } else if to.starts_with('/') {
        format!("{server}{to}")
    } else if to.starts_with('?') {
        format!("{server}{path}{to}")
    } else if to.is_empty() || to.split(['/', '?']).next().is_some_and(|first| first.contains(':')) {
        // `mailto:` and others
        return None;
    } else {
        format!("{server}{}{to}", &path[..=path.rfind('/')?])
    };
    // What was private stays private.
    let safe = next.starts_with("https:") || !from.https;
    safe.then_some(next)
}

/// A value in an address, after the `?`.
#[cfg_attr(not(any(feature = "outside", feature = "azure")), allow(dead_code))]
pub fn query(value: impl Display) -> String {
    let mut out = String::new();
    for b in value.to_string().bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b.into());
        } else {
            write!(out, "%{b:02X}").expect("a String takes everything");
        }
    }
    out
}

/// `me:pw` in an address, as a header wants it.
fn basic(login: &str) -> String {
    let (name, password) = login.split_once(':').unwrap_or((login, ""));
    let plain = |text: &str| decode(text, false).unwrap_or_else(|| text.to_string());
    format!("Basic {}", base64(format!("{}:{}", plain(name), plain(password)).as_bytes()))
}

/// The proxy for this address, as the environment names it.
fn proxy(address: &Address, outside: impl Fn(&str) -> Option<String>) -> Option<String> {
    let find = |name: &str| {
        let found = outside(&name.to_ascii_lowercase()).or_else(|| outside(name));
        found.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    };
    let host = address.host.to_ascii_lowercase();
    let direct = find("NO_PROXY").is_some_and(|names| {
        names.split(',').map(|n| n.trim().to_ascii_lowercase()).any(|name| {
            let end = name.trim_start_matches("*.").trim_start_matches('.');
            let part = host.strip_suffix(end).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'));
            name == "*" || (!end.is_empty() && part)
        })
    });
    if direct {
        return None;
    }
    let proxy = find(if address.https { "HTTPS_PROXY" } else { "HTTP_PROXY" }).or_else(|| find("ALL_PROXY"))?;
    Some(if proxy.contains("://") { proxy } else { format!("http://{proxy}") })
}

// ----------------------------------------------------------------------
// Connections
// ----------------------------------------------------------------------

/// A connection to another server.
struct Line {
    on: wire::Line,
    /// More than this many bytes of content are not read.
    most: usize,
    /// A proxy in between wants the whole address, and perhaps a login.
    through: Option<Option<String>>,
}

impl Deref for Line {
    type Target = wire::Line;

    fn deref(&self) -> &wire::Line {
        &self.on
    }
}

impl DerefMut for Line {
    fn deref_mut(&mut self) -> &mut wire::Line {
        &mut self.on
    }
}

static TRUST: LazyLock<Result<Arc<ClientConfig>, String>> = LazyLock::new(|| wire::trusted(&["http/1.1"], true));

type Free = HashMap<String, VecDeque<(Instant, Line)>>;

/// The connections that nobody uses now, by server, with when they were used.
static FREE: LazyLock<Mutex<Free>> = LazyLock::new(Mutex::default);

/// The one that was used last: the others can close when it is less busy.
fn take(server: &str) -> Option<Line> {
    let last = lock(&FREE).get_mut(server)?.pop_back();
    last.filter(|(used, _)| used.elapsed() < KEEP_OPEN).map(|(_, line)| line)
}

/// For the next question. Closes what nobody needed for a while.
fn give_back(server: &str, line: Line) {
    let now = Instant::now();
    let mut old = Vec::new();
    let mut free = lock(&FREE);
    for lines in free.values_mut() {
        while lines.front().is_some_and(|(used, _)| now.saturating_duration_since(*used) > KEEP_OPEN) {
            old.extend(lines.pop_front());
        }
    }
    if let Some(lines) = free.get_mut(server) {
        lines.push_back((now, line));
    } else {
        free.retain(|_, lines| !lines.is_empty());
        free.insert(server.into(), VecDeque::from([(now, line)]));
    }
    // Closing takes a moment, and others can go on.
    drop(free);
    drop(old);
}

impl Line {
    /// Through a proxy if there is one, and with HTTPS if the address says so.
    fn open(address: &Address, until: Instant, far: bool) -> Result<Line, Problem> {
        let proxy = if far { proxy(address, |name| std::env::var(name).ok()) } else { None };
        let line = match proxy {
            None => Line::new(wire::Line::open(address.host, address.port, until)?, None),
            Some(proxy) => Line::through(address, &proxy, until)?,
        };
        if !address.https {
            return Ok(line);
        }
        let trust = TRUST.clone().map_err(Problem::Strange)?;
        Ok(Line::new(line.on.safe(address.host, trust)?, line.through))
    }

    fn new(on: wire::Line, through: Option<Option<String>>) -> Line {
        Line { on, most: MAX_REPLY, through }
    }

    fn through(address: &Address, proxy: &str, until: Instant) -> Result<Line, Problem> {
        let Some(proxy) = Address::read(proxy).filter(|p| !p.https) else {
            return strange("the proxy in the environment must start with http://");
        };
        let login = proxy.login.map(basic);
        let mut line = Line::new(wire::Line::open(proxy.host, proxy.port, until)?, None);
        if !address.https {
            line.through = Some(login);
            return Ok(line);
        }
        // It passes everything on, and cannot look at it.
        let host = if address.host.contains(':') { format!("[{}]", address.host) } else { address.host.into() };
        let to = format!("{host}:{}", address.port);
        let login = login.map_or(String::new(), |l| format!("Proxy-Authorization: {l}\r\n"));
        line.stream.send(format!("CONNECT {to} HTTP/1.1\r\nHost: {to}\r\n{login}\r\n").as_bytes())?;
        let head = line.head()?;
        if head.status / 100 != 2 {
            return strange(format!("the proxy answers {}", head.status));
        }
        if !line.there().is_empty() {
            return strange("the proxy says too much");
        }
        Ok(line)
    }

    /// The head of a reply.
    fn head(&mut self) -> Result<Head, Problem> {
        loop {
            let there = self.there();
            if let Some(length) = end_of_head(&there[..there.len().min(MAX_HEAD)]) {
                return Head::read(&String::from_utf8_lossy(self.next(length)?));
            }
            if there.len() >= MAX_HEAD {
                return strange("the headers of the reply are too long");
            }
            self.more()?;
        }
    }

    /// The content comes in pieces, each with its length in front.
    fn pieces(&mut self) -> Result<Vec<u8>, Problem> {
        let mut all = Vec::new();
        loop {
            let length = self.text_line()?;
            let digits = length.split(';').next().unwrap_or_default().trim();
            let right = digits.bytes().all(|b| b.is_ascii_hexdigit());
            let Some(length) = usize::from_str_radix(digits, 16).ok().filter(|_| right) else {
                return strange("a piece of the reply has no good length");
            };
            if length == 0 {
                // More headers can come here. Nobody needs them.
                for _ in 0..100 {
                    if self.text_line()?.is_empty() {
                        return Ok(all);
                    }
                }
                return strange("the reply does not end");
            }
            if length > self.most - all.len() {
                return Err(Problem::TooMuch);
            }
            all.extend_from_slice(self.next(length)?);
            if !self.text_line()?.is_empty() {
                return strange("a piece of the reply has another length");
            }
        }
    }

    fn text_line(&mut self) -> Result<String, Problem> {
        loop {
            if let Some(length) = self.there().iter().position(|b| *b == b'\n') {
                let line = String::from_utf8_lossy(self.next(length + 1)?);
                return Ok(line.trim_end_matches(['\r', '\n']).to_string());
            }
            if self.there().len() > MAX_LINE {
                return strange("a line in the reply is too long");
            }
            self.more()?;
        }
    }

    /// Reads a whole reply. Also says whether the next question can go over this line.
    fn reply(&mut self) -> Result<(Came, bool), Problem> {
        let mut head = self.head()?;
        // "I am busy with it"
        while head.status / 100 == 1 {
            if head.status == 101 {
                return strange("the other server wants to speak something else than HTTP");
            }
            head = self.head()?;
        }
        let body = if matches!(head.status, 204 | 304) {
            Vec::new()
        } else if head.pieces {
            self.pieces()?
        } else if let Some(length) = head.length {
            if length > self.most {
                return Err(Problem::TooMuch);
            }
            self.next(length)?.to_vec()
        } else {
            head.keep = false;
            loop {
                match self.more() {
                    // With HTTPS, the other side has to say that this is the end.
                    // When it does not, there is a message in the error.
                    Err(e) if e.kind() == ErrorKind::UnexpectedEof && e.get_ref().is_none() => break,
                    more => more?,
                }
                if self.there().len() > self.most {
                    return Err(Problem::TooMuch);
                }
            }
            self.there().to_vec()
        };
        // When something came after it: whose is that?
        let keep = head.keep && self.there().is_empty();
        if keep {
            self.clear(KEEP_SPACE);
        }
        Ok((Came { status: head.status, json: head.json, body, location: head.location }, keep))
    }
}

/// What we need of the head of a reply.
#[derive(Debug, PartialEq)]
struct Head {
    status: u16,
    /// The connection stays open.
    keep: bool,
    length: Option<usize>,
    pieces: bool,
    json: bool,
    location: Option<String>,
}

impl Head {
    fn read(text: &str) -> Result<Head, Problem> {
        let mut lines = text.lines();
        let mut words = lines.next().unwrap_or_default().split(' ');
        let version = words.next().unwrap_or_default();
        let status = words.next().filter(|s| s.len() == 3).and_then(|s| s.parse().ok());
        let Some(status) = status.filter(|s| *s >= 100 && version.starts_with("HTTP/1.")) else {
            return strange("the reply is not HTTP/1.1");
        };
        let keep = version != "HTTP/1.0";
        let mut head = Head { status, keep, length: None, pieces: false, json: false, location: None };
        for line in lines.take_while(|l| !l.is_empty()) {
            let Some((name, value)) = line.split_once(':') else {
                return strange("a header of the reply has no `:`");
            };
            let value = value.trim();
            let is = |other: &str| name.eq_ignore_ascii_case(other);
            let has = |word: &str| value.to_ascii_lowercase().contains(word);
            if is("content-length") {
                let digits = value.bytes().all(|b| b.is_ascii_digit());
                let length = value.parse().ok().filter(|_| digits);
                if length.is_none() || head.length.is_some_and(|l| Some(l) != length) {
                    return strange("Content-Length of the reply is not right");
                }
                head.length = length;
            } else if is("transfer-encoding") {
                if !value.eq_ignore_ascii_case("chunked") {
                    return strange("the reply is packed in a way that we do not know");
                }
                head.pieces = true;
            } else if is("connection") {
                head.keep = (head.keep || has("keep-alive")) && !has("close");
            } else if is("content-type") {
                head.json = has("json");
            } else if is("location") {
                head.location = Some(value.to_string());
            }
        }
        // Two answers to the same question: do not trust what comes after it.
        head.keep &= !(head.pieces && head.length.is_some());
        Ok(head)
    }
}

// ----------------------------------------------------------------------
// Questions
// ----------------------------------------------------------------------

impl Ask<'_> {
    pub fn run(&self) -> Result<Came, Problem> {
        self.check_headers()?;
        let mut url = Cow::Borrowed(self.url);
        let mut left = if self.method == "GET" { self.redirects } else { 0 };
        loop {
            let came = self.once(&url)?;
            let moved = left > 0 && matches!(came.status, 301 | 302 | 303 | 307 | 308);
            let to = came.location.as_deref().filter(|_| moved).and_then(|to| follow(&url, to));
            match to {
                Some(to) => url = to.into(),
                None => return Ok(came),
            }
            left -= 1;
        }
    }

    /// A header with a new line in it would be two.
    fn check_headers(&self) -> Result<(), Problem> {
        let ours = ["content-length", "transfer-encoding", "connection"];
        let right = |(name, value): &(&str, &str)| {
            let sign = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
            !name.is_empty()
                && name.bytes().all(sign)
                && !value.chars().any(|c| c.is_control() && c != '\t')
                && !ours.iter().any(|o| name.eq_ignore_ascii_case(o))
        };
        if self.headers.iter().all(right) { Ok(()) } else { Err(Problem::Header) }
    }

    fn once(&self, url: &str) -> Result<Came, Problem> {
        let address = Address::read(url).ok_or(Problem::Address)?;
        let server = address.server;
        if self.far
            && let Some(mut line) = take(server)
            && line.is_open()
        {
            match self.ask(&mut line, &address) {
                // It closed just now. To ask for something twice is fine, and to change
                // something twice is not.
                Err(Problem::Network(_)) if self.method == "GET" && line.silent() => {}
                done => return finish(server, line, done),
            }
        }
        let until = self.until.min(Instant::now() + self.patience);
        let mut line = elsewhere(|| Line::open(&address, until, self.far))?;
        let done = self.ask(&mut line, &address);
        if self.far { finish(server, line, done) } else { done.map(|(came, _)| came) }
    }

    fn ask(&self, line: &mut Line, address: &Address) -> Result<(Came, bool), Problem> {
        let body = self.body.map_or(&[][..], |(_, bytes)| bytes);
        let mut out = String::with_capacity(512 + body.len());
        let mut add = |parts: &[&str]| parts.iter().for_each(|p| out.push_str(p));
        let whole = if line.through.is_some() { ["http://", address.named] } else { [""; 2] };
        add(&[self.method, " ", whole[0], whole[1], &address.target, " HTTP/1.1\r\n"]);
        if let Some(Some(login)) = &line.through {
            add(&["Proxy-Authorization: ", login, "\r\n"]);
        }
        let given = |name: &str| self.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
        let usual = [
            ("Host", address.named),
            ("User-Agent", "Marteko"),
            ("Accept", "application/json, */*;q=0.5"),
            ("Content-Type", self.body.map_or("", |(kind, _)| kind)),
        ];
        for (name, value) in usual.iter().filter(|(n, v)| !v.is_empty() && !given(n)).chain(&self.headers) {
            add(&[name, ": ", value, "\r\n"]);
        }
        if let Some(login) = address.login.filter(|_| !given("Authorization")) {
            add(&["Authorization: ", &basic(login), "\r\n"]);
        }
        // Servers want to hear that nothing comes.
        if self.body.is_some() || matches!(self.method, "POST" | "PUT" | "PATCH") {
            add(&["Content-Length: ", &body.len().to_string(), "\r\n"]);
        }
        add(&["\r\n"]);
        let mut out = out.into_bytes();
        out.extend_from_slice(body);

        line.most = self.most;
        line.stream.wire().until = self.until;
        line.clear(KEEP_SPACE);
        line.stream.send(&out)?;
        line.reply()
    }
}

fn finish(server: &str, line: Line, done: Result<(Came, bool), Problem>) -> Result<Came, Problem> {
    let (came, keep) = done?;
    if keep {
        give_back(server, line);
    }
    Ok(came)
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
