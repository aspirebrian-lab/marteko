//! HTTP/1.1 on top of `std::net`: one thread per connection, and a connection
//! stays open for the next request. No TLS: put it behind a web server that
//! has it before you open it to the internet.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use blast::json::Json;

use crate::live::Open;

const MAX_HEAD: u64 = 16 * 1024;
const MAX_BODY: usize = 2 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 1024;
/// How long a quiet connection stays open, and a slow one may take per read.
const PATIENCE: Duration = Duration::from_secs(20);
/// Without news, a live connection gets a sign of life this often. It is also
/// how the server finds out that the other side left.
const SIGN_OF_LIFE: Duration = Duration::from_secs(15);

pub struct Request {
    pub method: String,
    /// Without what comes after `?`.
    pub path: String,
    pub raw_query: String,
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
            body: body.into(),
            keep_open: true,
        }
    }

    /// `GET`, or `HEAD`: the same without the content.
    pub fn reads(&self) -> bool {
        self.method == "GET" || self.method == "HEAD"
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
    pub body: String,
    /// More comes later: the connection stays open for it.
    pub live: Option<Open>,
}

impl Response {
    pub fn json(status: u16, body: String) -> Response {
        Response {
            status,
            content_type: "application/json; charset=utf-8",
            body,
            live: None,
        }
    }

    pub fn html(body: &str) -> Response {
        Response {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body: body.into(),
            live: None,
        }
    }

    pub fn live(open: Open) -> Response {
        Response {
            status: 200,
            content_type: "text/event-stream; charset=utf-8",
            body: String::new(),
            live: Some(open),
        }
    }

    pub fn empty(status: u16) -> Response {
        Response {
            status,
            content_type: "",
            body: String::new(),
            live: None,
        }
    }

    /// `{"error": "..."}`: a BLAST page shows it in `if it fails`.
    pub fn problem(status: u16, message: &str) -> Response {
        Response::json(
            status,
            Json::object([("error", Json::from(message))]).to_string(),
        )
    }

    fn write(&self, out: &mut impl Write, head_only: bool, keep_open: bool) -> io::Result<()> {
        let reason = match self.status {
            200 => "OK",
            204 => "No Content",
            400 => "Bad Request",
            404 => "Not Found",
            405 => "Method Not Allowed",
            411 => "Length Required",
            413 => "Content Too Large",
            431 => "Request Header Fields Too Large",
            500 => "Internal Server Error",
            503 => "Service Unavailable",
            _ => "Unknown",
        };
        let mut text = format!("HTTP/1.1 {} {reason}\r\n", self.status);
        if self.status != 204 {
            text.push_str(&format!("Content-Type: {}\r\n", self.content_type));
        }
        if self.live.is_some() {
            // A web server in between must not save it up.
            text.push_str("X-Accel-Buffering: no\r\n");
        } else if self.status != 204 {
            text.push_str(&format!("Content-Length: {}\r\n", self.body.len()));
        }
        if self.status == 405 {
            text.push_str("Allow: GET, HEAD, POST\r\n");
        }
        text.push_str("Cache-Control: no-cache\r\nX-Content-Type-Options: nosniff\r\n");
        if !keep_open {
            text.push_str("Connection: close\r\n");
        }
        text.push_str("\r\n");
        if !head_only {
            text.push_str(&self.body);
        }
        // In one go, so it fits in as few packets as possible.
        out.write_all(text.as_bytes())?;
        out.flush()
    }
}

/// Why a request could not be read.
#[derive(Debug, PartialEq)]
pub enum Broken {
    /// The connection is gone, or too slow: there is nobody to answer.
    Gone,
    Answer(u16, &'static str),
}

impl From<io::Error> for Broken {
    fn from(_: io::Error) -> Broken {
        Broken::Gone
    }
}

/// One line of the head, without its end.
fn read_line(head: &mut io::Take<&mut impl BufRead>) -> Result<String, Broken> {
    let mut bytes = Vec::new();
    head.read_until(b'\n', &mut bytes)?;
    if bytes.last() != Some(&b'\n') {
        return Err(if head.limit() == 0 {
            Broken::Answer(431, "the headers are too long")
        } else {
            Broken::Gone
        });
    }
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.trim_end_matches(['\r', '\n']).to_string())
}

/// Reads one request. `out` is for telling the other side to go on.
pub fn read(input: &mut impl BufRead, out: &mut impl Write) -> Result<Request, Broken> {
    let mut head = input.take(MAX_HEAD);
    let first = read_line(&mut head)?;
    let words: Vec<&str> = first.split(' ').collect();
    let [method, target, version] = words[..] else {
        return Err(Broken::Answer(400, "this is not an HTTP request"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(Broken::Answer(400, "this server speaks HTTP/1.1"));
    }
    let mut request = Request::new(method, target, "");
    request.keep_open = version != "HTTP/1.0";
    let mut length: Option<usize> = None;
    let mut waits = false;
    loop {
        let header = read_line(&mut head)?;
        if header.is_empty() {
            break;
        }
        let Some((name, value)) = header.split_once(':') else {
            return Err(Broken::Answer(400, "a header has no `:`"));
        };
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => {
                let digits = !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
                let given = value.parse().ok().filter(|_| digits);
                if given.is_none() || length.is_some_and(|l| Some(l) != given) {
                    return Err(Broken::Answer(400, "Content-Length is not right"));
                }
                length = given;
            }
            "transfer-encoding" => {
                return Err(Broken::Answer(411, "send it with a Content-Length"));
            }
            "connection" => {
                let close = value.to_ascii_lowercase().contains("close");
                request.keep_open = request.keep_open && !close;
            }
            "expect" => waits = value.eq_ignore_ascii_case("100-continue"),
            _ => {}
        }
    }
    let length = length.unwrap_or(0);
    if length > MAX_BODY {
        return Err(Broken::Answer(413, "this is too much to send at once"));
    }
    if waits && length > 0 {
        out.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        out.flush()?;
    }
    // Grows while it arrives, so a promise of a lot of data costs nothing.
    input.take(length as u64).read_to_end(&mut request.body)?;
    if request.body.len() < length {
        return Err(Broken::Gone);
    }
    Ok(request)
}

/// Answers every request, forever. Gives a message when it cannot start.
pub fn listen(
    name: &str,
    docs: bool,
    respond: impl Fn(&Request) -> Response + Send + Sync + 'static,
) -> Result<(), String> {
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = std::env::var("PORT").unwrap_or_else(|_| "8080".into());
    let number: u16 = port
        .parse()
        .map_err(|_| format!("PORT is `{port}`, and that is not a port number"))?;
    let listener = TcpListener::bind((host.as_str(), number)).map_err(|e| match e.kind() {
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
    println!("{name} is running on http://{shown}");
    if docs {
        println!("What it can do: http://{shown}/docs");
    }
    println!("Press Ctrl+C to stop.");

    everyone_gets_a_turn();
    let respond = Arc::new(respond);
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            // Too many open files, for example: give it a moment.
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        let place = Place::take(&open);
        let respond = respond.clone();
        let spawned = std::thread::Builder::new().spawn(move || {
            // A visitor who leaves halfway is not a problem of the server.
            let _ = connection(stream, &*respond, place.full);
            drop(place);
        });
        if let Err(e) = spawned {
            eprintln!("Cannot start a thread for a visitor: {e}");
        }
    }
    Ok(())
}

/// Windows lets a thread that just woke up go first. Every visitor has a thread
/// here, so with many of them the busy ones would keep waking each other up, and
/// someone else could wait for seconds. This turns that off for this program.
fn everyone_gets_a_turn() {
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
            fn SetProcessPriorityBoost(process: *mut std::ffi::c_void, disable: i32) -> i32;
        }
        // Safe: it only changes a setting of this program. When it does not
        // work, the server still does.
        unsafe { SetProcessPriorityBoost(GetCurrentProcess(), 1) };
    }
}

/// Counts the open connections.
struct Place {
    open: Arc<AtomicUsize>,
    full: bool,
}

impl Place {
    fn take(open: &Arc<AtomicUsize>) -> Place {
        let before = open.fetch_add(1, Ordering::Relaxed);
        Place {
            open: open.clone(),
            full: before >= MAX_CONNECTIONS,
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.open.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Writes news when there is some, until the other side leaves or is too slow.
fn send_news(open: &Open, out: &mut impl Write) -> io::Result<()> {
    loop {
        let text = match open.news.recv_timeout(SIGN_OF_LIFE) {
            Ok(json) => format!("data: {json}\n\n"),
            Err(RecvTimeoutError::Timeout) => ":\n\n".into(),
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        out.write_all(text.as_bytes())?;
        out.flush()?;
    }
}

fn connection(
    stream: TcpStream,
    respond: &dyn Fn(&Request) -> Response,
    full: bool,
) -> io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    stream.set_nodelay(true)?;
    let mut out = &stream;
    if full {
        return Response::problem(503, "the server is too busy; try again later")
            .write(&mut out, false, false);
    }
    let mut input = BufReader::new(&stream);
    loop {
        let request = match read(&mut input, &mut out) {
            Ok(r) => r,
            Err(Broken::Gone) => return Ok(()),
            Err(Broken::Answer(status, message)) => {
                return Response::problem(status, message).write(&mut out, false, false);
            }
        };
        // A bug in one answer must not stop the server.
        let response = catch_unwind(AssertUnwindSafe(|| respond(&request)))
            .unwrap_or_else(|_| Response::problem(500, "something went wrong on the server"));
        let keep_open = request.keep_open && response.live.is_none();
        response.write(&mut out, request.method == "HEAD", keep_open)?;
        if let Some(open) = response.live {
            return send_news(&open, &mut out);
        }
        if !keep_open {
            return Ok(());
        }
    }
}
