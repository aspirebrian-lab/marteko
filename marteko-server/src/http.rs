//! HTTP/1.1: reads requests and writes answers. A connection stays open for the
//! next request. `shared.rs`, `crew.rs` and `threads.rs` move the bytes. No TLS: put it
//! behind a web server that has it before you open it to the internet.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
#[cfg(any(target_os = "linux", windows))]
use std::net::TcpStream;
#[cfg(windows)]
use std::net::ToSocketAddrs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, LazyLock};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use marteko::json::Json;

use crate::live::Open;
use crate::log::Level;
use crate::trace::Parent;

const MAX_HEAD: usize = 16 * 1024;
/// More than this cannot come in at once.
static MAX_BODY: AtomicUsize = AtomicUsize::new(2 * 1024 * 1024);
/// A quiet connection keeps this much memory for the next request.
const MIN_SPACE: usize = 4 * 1024;
/// How long a quiet connection stays open, and a slow one may take per read.
pub(crate) const PATIENCE: Duration = Duration::from_secs(20);
/// Without news, a live connection gets a sign of life this often. It is also
/// how the server finds out that the other side left.
pub(crate) const SIGN_OF_LIFE: Duration = Duration::from_secs(15);

pub struct Request {
    pub method: String,
    /// Without what comes after `?`.
    pub path: String,
    pub raw_query: String,
    /// `name=value; other=value`
    pub cookies: String,
    /// The header with the same name.
    pub authorization: String,
    /// The web server in front of this one speaks HTTPS with the visitor.
    pub https: bool,
    /// The browser says that a page on another website asks this.
    pub from_elsewhere: bool,
    /// The other side of the connection.
    pub peer: IpAddr,
    /// For whom a web server in front of this one asks it.
    pub forwarded_for: Option<IpAddr>,
    /// The trace that this is a part of.
    pub parent: Option<Parent>,
    pub body: Vec<u8>,
    pub keep_open: bool,
}

impl Request {
    pub fn new(method: &str, target: &str, body: &str) -> Request {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        Request {
            method: method.into(),
            path: path.into(),
            raw_query: query.into(),
            cookies: String::new(),
            authorization: String::new(),
            https: false,
            from_elsewhere: false,
            peer: Ipv4Addr::LOCALHOST.into(),
            forwarded_for: None,
            parent: None,
            body: body.into(),
            keep_open: true,
        }
    }

    /// `GET`, or `HEAD`: the same without the content.
    pub fn reads(&self) -> bool {
        self.method == "GET" || self.method == "HEAD"
    }

    /// Who asks this. Anyone can say that they ask it for someone else, so only a
    /// web server on this computer is believed. `MARTEKO_PROXY=on` says that there is always
    /// one in front, on another computer: that is how a cloud works.
    pub fn visitor(&self) -> IpAddr {
        static PROXY: LazyLock<bool> =
            LazyLock::new(|| std::env::var("MARTEKO_PROXY").as_deref() == Ok("on"));
        self.visitor_behind(*PROXY)
    }

    pub(crate) fn visitor_behind(&self, proxy: bool) -> IpAddr {
        let believed = proxy || self.peer.to_canonical().is_loopback();
        self.forwarded_for.filter(|_| believed).unwrap_or(self.peer)
    }

    pub fn cookie(&self, name: &str) -> Option<&str> {
        let mut pairs = self.cookies.split(';').filter_map(|pair| pair.trim().split_once('='));
        pairs.find(|(n, _)| *n == name).map(|(_, value)| value)
    }

    /// `x` in `?search=x`.
    pub fn query(&self, name: &str) -> Option<String> {
        self.raw_query.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(key, true)? == name).then(|| decode(value, true))?
        })
    }
}

/// `%20` becomes a space; in a query, `+` too. `None` when it is not UTF-8.
pub fn decode(text: &str, query: bool) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut left = text.as_bytes();
    while let [first, tail @ ..] = left {
        left = tail;
        match (first, tail) {
            (b'%', [a, b, rest @ ..]) if a.is_ascii_hexdigit() && b.is_ascii_hexdigit() => {
                let digit = |d: &u8| (*d as char).to_digit(16).unwrap_or(0) as u8;
                out.push(digit(a) * 16 + digit(b));
                left = rest;
            }
            (b'+', _) if query => out.push(b' '),
            _ => out.push(*first),
        }
    }
    String::from_utf8(out).ok()
}

pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    /// More comes later: the connection stays open for it.
    pub live: Option<Open>,
    /// For `Set-Cookie`.
    pub cookie: Option<String>,
    /// For `Retry-After`, in seconds.
    pub wait: Option<u64>,
}

impl Response {
    fn new(status: u16, content_type: &'static str, body: impl Into<Vec<u8>>) -> Response {
        Response {
            status,
            content_type,
            body: body.into(),
            live: None,
            cookie: None,
            wait: None,
        }
    }

    pub fn json(status: u16, body: String) -> Response {
        Response::new(status, "application/json; charset=utf-8", body)
    }

    pub fn html(body: &str) -> Response {
        Response::new(200, "text/html; charset=utf-8", body)
    }

    /// Something for another program.
    #[cfg(feature = "own-server")]
    pub(crate) fn bytes(body: Vec<u8>) -> Response {
        Response::new(200, "application/octet-stream", body)
    }

    pub fn live(open: Open) -> Response {
        Response {
            live: Some(open),
            ..Response::new(200, "text/event-stream; charset=utf-8", "")
        }
    }

    pub fn empty(status: u16) -> Response {
        Response::new(status, "", "")
    }

    /// `{"error": "..."}`: a Marteko page shows it in `if it fails`.
    pub fn problem(status: u16, message: &str) -> Response {
        Response::json(
            status,
            Json::object([("error", Json::from(message))]).to_string(),
        )
    }

    pub(crate) fn too_busy() -> Response {
        Response::problem(503, "the server is too busy; try again later")
    }

    /// Adds this to `out`, as HTTP.
    pub(crate) fn write(&self, out: &mut Vec<u8>, head_only: bool, keep_open: bool) {
        let reason = match self.status {
            200 => "OK",
            204 => "No Content",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            409 => "Conflict",
            411 => "Length Required",
            413 => "Content Too Large",
            429 => "Too Many Requests",
            431 => "Request Header Fields Too Large",
            500 => "Internal Server Error",
            503 => "Service Unavailable",
            _ => "Unknown",
        };
        let body = if head_only { &[][..] } else { &self.body };
        out.reserve(256 + body.len());
        let mut add = |text: &str| out.extend_from_slice(text.as_bytes());
        add(&format!("HTTP/1.1 {} {reason}\r\n", self.status));
        if self.status != 204 {
            add("Content-Type: ");
            add(self.content_type);
            add("\r\n");
        }
        if self.live.is_some() {
            // A web server in between must not save it up.
            add("X-Accel-Buffering: no\r\n");
        } else if self.status != 204 {
            add(&format!("Content-Length: {}\r\n", self.body.len()));
        }
        if self.status == 405 {
            add("Allow: GET, HEAD, POST\r\n");
        }
        // What one visitor gets is not for another one.
        add("Cache-Control: private, no-cache\r\nX-Content-Type-Options: nosniff\r\n");
        if let Some(seconds) = self.wait {
            add(&format!("Retry-After: {seconds}\r\n"));
        }
        if let Some(cookie) = &self.cookie {
            add(&format!("Set-Cookie: {cookie}\r\n"));
        }
        if !keep_open {
            add("Connection: close\r\n");
        }
        add("\r\n");
        out.extend_from_slice(body);
    }
}

/// What a connection has to do now.
#[allow(clippy::large_enum_variant)] // There is one for each connection that is busy.
pub(crate) enum Step {
    /// Read more: there is no whole request yet.
    More,
    /// Tell the other side to send the rest.
    GoOn,
    Answer(Request),
    /// This is not a good request. The connection must close after this answer.
    Broken(u16, &'static str),
}

/// What came in over a connection, and is not answered yet.
pub(crate) struct Arriving {
    peer: IpAddr,
    https: bool,
    bytes: Vec<u8>,
    /// How much of `bytes` is filled.
    filled: usize,
    head: Option<Head>,
}

struct Head {
    request: Request,
    /// Where the content starts and ends in `bytes`.
    start: usize,
    end: usize,
    /// The other side waits for a sign before it sends the content.
    waits: bool,
}

impl Arriving {
    /// Only the Linux crew and the Windows shared loop start from a stream.
    #[cfg(any(target_os = "linux", windows))]
    pub fn new(stream: &TcpStream) -> io::Result<Arriving> {
        Ok(Arriving::from(stream.peer_addr()?.ip()))
    }

    pub fn from(peer: IpAddr) -> Arriving {
        Arriving { peer, https: false, bytes: Vec::new(), filled: 0, head: None }
    }

    #[cfg(feature = "server-tls")]
    pub fn from_https(peer: IpAddr) -> Arriving {
        Arriving { peer, https: true, bytes: Vec::new(), filled: 0, head: None }
    }

    /// Where the next bytes must go. Call [`Arriving::arrived`] after that.
    pub fn space(&mut self) -> &mut [u8] {
        // Grows while it arrives, so a promise of a lot of data costs nothing.
        if self.bytes.len() - self.filled < MIN_SPACE / 2 {
            self.bytes.resize((self.filled * 2).max(MIN_SPACE), 0);
        }
        &mut self.bytes[self.filled..]
    }

    pub fn arrived(&mut self, count: usize) {
        self.filled += count;
    }

    /// Nothing comes for a while: a quiet connection needs no memory for it.
    #[cfg(target_os = "linux")]
    pub fn rest(&mut self) {
        if self.filled == 0 {
            self.bytes = Vec::new();
        }
    }

    pub fn next(&mut self) -> Step {
        if self.head.is_none() {
            let now = &self.bytes[..self.filled];
            let Some(start) = end_of_head(&now[..now.len().min(MAX_HEAD)]) else {
                return if now.len() >= MAX_HEAD {
                    Step::Broken(431, "the headers are too long")
                } else {
                    Step::More
                };
            };
            match read_head(&now[..start]) {
                Ok(mut head) => {
                    // TLS is authoritative; headers cannot downgrade a secure request.
                    if self.https {
                        head.request.https = true;
                    }
                    self.head = Some(head);
                }
                Err((status, message)) => return Step::Broken(status, message),
            }
        }
        let Some(head) = &mut self.head else {
            return Step::More;
        };
        if self.filled < head.end {
            return if std::mem::take(&mut head.waits) { Step::GoOn } else { Step::More };
        }
        let Some(Head { mut request, start, end, .. }) = self.head.take() else {
            return Step::More;
        };
        request.peer = self.peer;
        request.body = self.bytes[start..end].to_vec();
        // The next request may be there already.
        self.bytes.copy_within(end..self.filled, 0);
        self.filled -= end;
        if self.bytes.len() > MAX_HEAD && self.filled < MIN_SPACE {
            self.bytes.truncate(MIN_SPACE);
            self.bytes.shrink_to_fit();
        }
        Step::Answer(request)
    }
}

/// The head ends with an empty line. Gives where the content starts.
pub(crate) fn end_of_head(bytes: &[u8]) -> Option<usize> {
    let mut line = 0;
    while let Some(length) = bytes[line..].iter().position(|b| *b == b'\n') {
        let next = line + length + 1;
        if matches!(&bytes[line..next], b"\n" | b"\r\n") {
            return Some(next);
        }
        line = next;
    }
    None
}

fn read_head(bytes: &[u8]) -> Result<Head, (u16, &'static str)> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.lines();
    let mut words = lines.next().unwrap_or("").split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err((400, "this is not an HTTP request"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err((400, "this server speaks HTTP/1.1"));
    }
    let mut request = Request::new(method, target, "");
    request.keep_open = version != "HTTP/1.0";
    let mut length: Option<usize> = None;
    let mut waits = false;
    for header in lines.take_while(|l| !l.is_empty()) {
        let Some((name, value)) = header.split_once(':') else {
            return Err((400, "a header has no `:`"));
        };
        let value = value.trim();
        let is = |other: &str| name.eq_ignore_ascii_case(other);
        if is("content-length") {
            let digits = !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
            let given = value.parse().ok().filter(|_| digits);
            if given.is_none() || length.is_some_and(|l| Some(l) != given) {
                return Err((400, "Content-Length is not right"));
            }
            length = given;
        } else if is("transfer-encoding") {
            return Err((411, "send it with a Content-Length"));
        } else if is("connection") {
            let close = value.to_ascii_lowercase().contains("close");
            request.keep_open = request.keep_open && !close;
        } else if is("cookie") {
            if !request.cookies.is_empty() {
                request.cookies.push(';');
            }
            request.cookies.push_str(value);
        } else if is("authorization") {
            request.authorization = value.into();
        } else if is("sec-fetch-site") {
            request.from_elsewhere = value.eq_ignore_ascii_case("cross-site");
        } else if is("x-forwarded-for") {
            // The last one is from the nearest web server. Anyone can make up the others.
            let last = value.rsplit(',').next().unwrap_or("").trim();
            let with_port = || last.parse::<SocketAddr>().map(|a| a.ip());
            request.forwarded_for = last.parse().or_else(|_| with_port()).ok();
        } else if is("x-forwarded-proto") {
            request.https = value.eq_ignore_ascii_case("https");
        } else if is("traceparent") {
            request.parent = Parent::read(value);
        } else if is("expect") {
            waits = value.eq_ignore_ascii_case("100-continue");
        }
    }
    let length = length.unwrap_or(0);
    if length > MAX_BODY.load(Ordering::Relaxed) {
        return Err((413, "this is too much to send at once"));
    }
    Ok(Head {
        request,
        start: bytes.len(),
        end: bytes.len() + length,
        waits,
    })
}

/// For a server that gets its questions from other programs.
#[cfg(feature = "own-server")]
pub fn allow_body(most: usize) {
    MAX_BODY.store(most, Ordering::Relaxed);
}

/// Makes the answer to a request.
pub(crate) type Respond = dyn Fn(&Request) -> Response + Send + Sync;

/// What happens with the connection after an answer.
pub(crate) struct After {
    /// It must close.
    pub last: bool,
    /// Or it stays open for news.
    pub live: Option<Open>,
}

/// Does a step that is not [`Step::More`]: adds what must be sent to `out`.
pub(crate) fn answer(step: &Step, respond: &Respond, out: &mut Vec<u8>) -> After {
    let mut after = After {
        last: false,
        live: None,
    };
    match step {
        Step::More => {}
        Step::GoOn => out.extend_from_slice(b"HTTP/1.1 100 Continue\r\n\r\n"),
        Step::Broken(status, message) => {
            Response::problem(*status, message).write(out, false, false);
            after.last = true;
        }
        Step::Answer(request) => {
            // A bug in one answer must not stop the server.
            let response = catch_unwind(AssertUnwindSafe(|| respond(request)))
                .unwrap_or_else(|_| Response::problem(500, "something went wrong on the server"));
            let keep_open = request.keep_open && response.live.is_none();
            response.write(out, request.method == "HEAD", keep_open);
            after.last = !keep_open && response.live.is_none();
            after.live = response.live;
        }
    }
    after
}

#[cfg(windows)]
fn open(host: &str, port: u16) -> io::Result<TcpListener> {
    let mut problem = io::Error::other("this name has no address");
    for at in (host, port).to_socket_addrs()? {
        match crate::shared::open(at) {
            Err(e) => problem = e,
            open => return open,
        }
    }
    Err(problem)
}

/// More visitors can come at the same moment than Rust lets wait at the door. The others
/// would try again after a second.
#[cfg(not(windows))]
pub(crate) fn open(host: &str, port: u16) -> io::Result<TcpListener> {
    use std::os::fd::AsRawFd;
    const WAITING: std::ffi::c_int = 4096;
    unsafe extern "C" {
        fn listen(socket: std::ffi::c_int, waiting: std::ffi::c_int) -> std::ffi::c_int;
    }
    let listener = TcpListener::bind((host, port))?;
    // SAFETY: the socket is open and listens already: this only makes the row longer.
    match unsafe { listen(listener.as_raw_fd(), WAITING) } {
        0 => Ok(listener),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Answers every request, forever. Gives a message when it cannot start.
pub fn listen(
    name: &str,
    docs: bool,
    respond: impl Fn(&Request) -> Response + Send + Sync + 'static,
) -> Result<(), String> {
    listen_with(name, docs, Box::new(respond), Mode::Http)
}

#[cfg(feature = "server-tls")]
pub(crate) fn listen_https(
    name: &str,
    docs: bool,
    config: Arc<rustls::ServerConfig>,
    respond: impl Fn(&Request) -> Response + Send + Sync + 'static,
) -> Result<(), String> {
    listen_with(name, docs, Box::new(respond), Mode::Https(config))
}

#[cfg(feature = "server-tls")]
enum Mode {
    Http,
    Https(Arc<rustls::ServerConfig>),
}

#[cfg(not(feature = "server-tls"))]
enum Mode { Http }

fn listen_with(name: &str, docs: bool, respond: Box<Respond>, mode: Mode) -> Result<(), String> {
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = std::env::var("PORT").unwrap_or_else(|_| "8080".into());
    let number: u16 = port
        .parse()
        .map_err(|_| format!("PORT is `{port}`, and that is not a port number"))?;
    let listener = open(&host, number).map_err(|e| match e.kind() {
        io::ErrorKind::AddrInUse => format!(
            "Port {number} is in use already. Stop the other server, or set PORT to another number."
        ),
        _ => format!("Cannot listen on {host}:{number}: {e}"),
    })?;
    let at = listener.local_addr().map_err(|e| e.to_string())?;
    let shown = if at.ip().is_loopback() || at.ip().is_unspecified() {
        format!("localhost:{}", at.port())
    } else {
        at.to_string()
    };
    let scheme = match &mode {
        Mode::Http => "http",
        #[cfg(feature = "server-tls")]
        Mode::Https(_) => "https",
    };
    if crate::log::as_json() {
        crate::log::log(Level::Info, format_args!("{name} is running on {scheme}://{shown}"), &[]);
    } else {
        println!("{name} is running on {scheme}://{shown}");
        if docs {
            println!("What it can do: {scheme}://{shown}/docs");
        }
        println!("Press Ctrl+C to stop.");
    }

    #[cfg(not(windows))]
    crate::stop::listen().map_err(|e| format!("The server cannot start: {e}"))?;
    match mode {
        Mode::Http => run_on(&listener, respond),
        #[cfg(feature = "server-tls")]
        Mode::Https(config) => crate::threads::run_https(&listener, respond, config)
            .map_err(|e| format!("The HTTPS server cannot start: {e}")),
    }
}

/// Answers whoever comes here, forever.
pub(crate) fn run_on(listener: &TcpListener, respond: Box<Respond>) -> Result<(), String> {
    #[cfg(windows)]
    use crate::shared::run;
    #[cfg(target_os = "linux")]
    use crate::crew::run;
    #[cfg(not(any(windows, target_os = "linux")))]
    use crate::threads::run;
    run(listener, respond).map_err(|e| format!("The server cannot start: {e}"))
}

/// Counts the open connections.
pub(crate) struct Place {
    open: Arc<AtomicUsize>,
    /// How many there were before this one.
    pub number: usize,
}

impl Place {
    pub fn take(open: &Arc<AtomicUsize>) -> Place {
        Place {
            number: open.fetch_add(1, Ordering::Relaxed),
            open: open.clone(),
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.open.fetch_sub(1, Ordering::Relaxed);
    }
}
