//! The development server: static files, the app's WebAssembly, an `/api`
//! proxy to your backend, and a live-reload channel.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::config::Config;

/// Shared between the server threads and the file watcher.
pub struct Dev {
    pub config: Config,
    /// Open browser tabs waiting for "reload" or an error.
    clients: Mutex<Vec<Sender<String>>>,
    /// The last build error, shown to tabs that open while it is broken.
    pub error: Mutex<Option<String>>,
}

impl Dev {
    pub fn new(config: Config) -> Dev {
        Dev {
            config,
            clients: Mutex::new(Vec::new()),
            error: Mutex::new(None),
        }
    }

    /// Tells every open tab to reload, or to show an error.
    pub fn broadcast(&self, message: &str) {
        self.clients
            .lock()
            .unwrap()
            .retain(|c| c.send(message.to_string()).is_ok());
    }
}

/// Added to index.html in development: reload on "reload", show anything else
/// as an error box (a build error).
const RELOAD_SCRIPT: &str = r#"<script id="marteko-dev-reload">(()=>{const s=new EventSource("/__marteko/reload");s.onmessage=e=>{if(e.data==="reload"){window.dispatchEvent(new Event("marteko:dev-reload"));location.reload();return}let b=document.getElementById("marteko-dev-error");if(!b){b=document.createElement("pre");b.id="marteko-dev-error";b.style.cssText="position:fixed;left:16px;right:16px;bottom:16px;z-index:9999;margin:0;padding:14px 16px;max-height:60vh;overflow:auto;background:#15171d;color:#f3f0d8;border:2px solid #f5e642;border-radius:12px;box-shadow:4px 4px 0 #000;font:12.5px/1.5 ui-monospace,Consolas,monospace;white-space:pre-wrap";document.body.appendChild(b)}b.textContent="Build failed. Fix it and save; this page updates by itself.\n\n"+e.data}})()</script>"#;

pub fn start(dev: Arc<Dev>) -> Result<(), String> {
    let address = format!("127.0.0.1:{}", dev.config.port);
    let listener = TcpListener::bind(&address).map_err(|e| {
        format!("Cannot use port {}: {e}. Is `marteko dev` already running? Change `port` in Marteko.toml to use another.", dev.config.port)
    })?;
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let dev = Arc::clone(&dev);
            thread::spawn(move || {
                let _ = handle(stream, &dev);
            });
        }
    });
    Ok(())
}

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn read_request(stream: &TcpStream) -> io::Result<Request> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let mut headers = Vec::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = header.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let length: usize = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length.min(10 * 1024 * 1024)];
    reader.read_exact(&mut body)?;
    Ok(Request {
        method,
        target,
        headers,
        body,
    })
}

fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        502 => "Bad Gateway",
        _ => "Error",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

fn handle(mut stream: TcpStream, dev: &Dev) -> io::Result<()> {
    let request = read_request(&stream)?;
    let path = request.target.split('?').next().unwrap_or("/").to_string();

    if path == "/__marteko/reload" {
        return reload_channel(stream, dev);
    }
    if let Some(backend) = &dev.config.api_proxy
        && (path == "/api" || path.starts_with("/api/"))
    {
        return proxy(stream, &request, backend);
    }
    match path.as_str() {
        "/marteko.js" => respond(
            &mut stream,
            200,
            "text/javascript; charset=utf-8",
            marteko::assets::JS.as_bytes(),
        ),
        "/marteko.css" => respond(
            &mut stream,
            200,
            "text/css; charset=utf-8",
            marteko::assets::CSS.as_bytes(),
        ),
        "/app.wasm" => match std::fs::read(dev.config.wasm_path()) {
            Ok(bytes) => respond(&mut stream, 200, "application/wasm", &bytes),
            Err(_) => respond(
                &mut stream,
                404,
                "text/plain; charset=utf-8",
                b"The app is not built yet (or the build failed). Check the terminal.",
            ),
        },
        _ => static_file(&mut stream, dev, &path),
    }
}

fn static_file(stream: &mut TcpStream, dev: &Dev, path: &str) -> io::Result<()> {
    let public = dev.config.public_dir();
    let relative = Path::new(path.trim_start_matches('/'));
    // Never serve anything outside public/ (like ../Cargo.toml).
    if relative
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return respond(stream, 404, "text/plain", b"Not found");
    }
    let file = public.join(relative);
    if file.is_file() && !path.ends_with("index.html") {
        let bytes = std::fs::read(&file)?;
        return respond(stream, 200, content_type(&file), &bytes);
    }
    // A path that looks like a file but does not exist: a real 404.
    if relative.extension().is_some() && !path.ends_with("index.html") {
        return respond(stream, 404, "text/plain", b"Not found");
    }
    // Everything else gets the app (so links like /settings work too),
    // with the live-reload script added.
    let html = std::fs::read_to_string(public.join("index.html"))
        .unwrap_or_else(|_| "<!doctype html><body><div id=\"app\"></div><script src=\"/marteko.js\" defer></script></body>".into());
    let html = match html.rfind("</body>") {
        Some(i) => format!("{}{RELOAD_SCRIPT}\n{}", &html[..i], &html[i..]),
        None => format!("{html}{RELOAD_SCRIPT}"),
    };
    respond(stream, 200, "text/html; charset=utf-8", html.as_bytes())
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Passes the request on to the backend and streams the answer back.
/// Streaming matters for live events (`/api/events`), which never end.
fn proxy(mut client: TcpStream, request: &Request, backend: &str) -> io::Result<()> {
    let mut upstream = match TcpStream::connect(backend) {
        Ok(s) => s,
        Err(_) => {
            let message = format!(
                "{{\"error\":\"The backend at {backend} is not reachable. Is it running? Start it with `marteko run`.\"}}"
            );
            return respond(&mut client, 502, "application/json", message.as_bytes());
        }
    };
    upstream.set_nodelay(true)?;
    client.set_nodelay(true)?;
    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {backend}\r\nConnection: close\r\n",
        request.method, request.target
    );
    for (k, v) in &request.headers {
        if !k.eq_ignore_ascii_case("host") && !k.eq_ignore_ascii_case("connection") {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
    }
    head.push_str("\r\n");
    upstream.write_all(head.as_bytes())?;
    upstream.write_all(&request.body)?;
    io::copy(&mut upstream, &mut client)?;
    Ok(())
}

/// A Server-Sent Events stream per open tab, used for live reload.
fn reload_channel(mut stream: TcpStream, dev: &Dev) -> io::Result<()> {
    let (sender, receiver) = mpsc::channel::<String>();
    dev.clients.lock().unwrap().push(sender);
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: keep-alive\r\n\r\n: connected\n\n")?;
    if let Some(error) = dev.error.lock().unwrap().clone() {
        stream.write_all(event(&error).as_bytes())?;
    }
    loop {
        let chunk = match receiver.recv_timeout(Duration::from_secs(15)) {
            Ok(message) => event(&message),
            Err(RecvTimeoutError::Timeout) => ": ping\n\n".to_string(),
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        stream.write_all(chunk.as_bytes())?;
        stream.flush()?;
    }
}

/// One SSE message; every line of the text gets its own `data:` field.
fn event(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        out.push_str("data: ");
        out.push_str(line);
        out.push('\n');
    }
    out.push('\n');
    out
}
