//! The chat backend: a JSON API and live events. Nothing else.
//!
//! It knows nothing about the frontend. Your Marteko app talks to it over
//! HTTP, just like an Angular or React app would. See `API.md` for every
//! endpoint.
//!
//! Run it with `cargo run -p chat-server` (port 8080), or pick a port with
//! `cargo run -p chat-server -- --port 9000`.

mod db;
mod http;

use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use chat_shared::{JsonValue, ServerEvent, validate_author, validate_channel_name, validate_text};

use db::{Db, now_ms};
use http::{Request, Response};

struct State {
    db: Mutex<Db>,
    listeners: Mutex<Vec<Sender<String>>>,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let port = arg("--port").unwrap_or_else(|| "8080".into());

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let state = Arc::new(State {
        db: Mutex::new(Db::open(root.join("data").join("chat.json"))),
        listeners: Mutex::new(Vec::new()),
    });

    let address = format!("127.0.0.1:{port}");
    let listener =
        TcpListener::bind(&address).unwrap_or_else(|e| panic!("Cannot listen on {address}: {e}"));
    println!();
    println!("  Chat API running on http://localhost:{port}/api");
    println!("  Try it: http://localhost:{port}/api/channels");
    println!();

    for stream in listener.incoming().flatten() {
        let state = Arc::clone(&state);
        thread::spawn(move || handle(stream, &state));
    }
}

fn handle(mut stream: TcpStream, state: &State) {
    let Ok(request) = Request::read(&stream) else {
        return;
    };
    if request.method == "GET" && request.path == "/api/events" {
        return stream_events(stream, state);
    }
    let response = route(&request, state);
    let _ = response.write(&mut stream);
}

fn route(req: &Request, state: &State) -> Response {
    let parts: Vec<&str> = req.path.trim_matches('/').split('/').collect();
    match (req.method.as_str(), parts.as_slice()) {
        ("GET", [""]) => Response::new(
            200,
            "text/plain; charset=utf-8",
            "Marteko chat API. Everything lives under /api. See chat-server/API.md.",
        ),
        ("GET", ["api", "health"]) => Response::json(200, r#"{"ok":true}"#),

        ("GET", ["api", "initial"]) => Response::json(
            200,
            state.db.lock().unwrap().initial_data().to_json_string(),
        ),
        ("GET", ["api", "channels"]) => {
            Response::json(200, state.db.lock().unwrap().channels.to_json_string())
        }
        ("POST", ["api", "channels"]) => create_channel(req, state),

        ("GET", ["api", "channels", id, "messages"]) => {
            let Ok(id) = id.parse::<u64>() else {
                return Response::error(400, "Bad channel id");
            };
            let before = req.query.get("before").and_then(|b| b.parse().ok());
            let db = state.db.lock().unwrap();
            if !db.channels.iter().any(|c| c.id == id) {
                return Response::error(404, "No such channel");
            }
            Response::json(200, db.page(id, before).to_json_string())
        }
        ("POST", ["api", "channels", id, "messages"]) => create_message(req, id, state),

        _ => Response::error(404, "Not found"),
    }
}

fn create_channel(req: &Request, state: &State) -> Response {
    let Ok(body) = marteko::json::parse(&req.body) else {
        return Response::error(400, "Invalid JSON");
    };
    let name = match validate_channel_name(body.get("name").as_str().unwrap_or("")) {
        Ok(name) => name,
        Err(e) => return Response::error(400, e),
    };
    let topic: String = body
        .get("topic")
        .as_str()
        .unwrap_or("")
        .trim()
        .chars()
        .take(120)
        .collect();
    let channel = {
        let mut db = state.db.lock().unwrap();
        if db.channels.iter().any(|c| c.name == name) {
            return Response::error(409, "A channel with that name exists already");
        }
        let channel = db.add_channel(name, topic);
        db.save();
        channel
    };
    broadcast(state, &ServerEvent::ChannelCreated(channel.clone()));
    Response::json(201, channel.to_json_string())
}

fn create_message(req: &Request, id: &str, state: &State) -> Response {
    let Ok(channel_id) = id.parse::<u64>() else {
        return Response::error(400, "Bad channel id");
    };
    let Ok(body) = marteko::json::parse(&req.body) else {
        return Response::error(400, "Invalid JSON");
    };
    let author = match validate_author(body.get("author").as_str().unwrap_or("")) {
        Ok(a) => a,
        Err(e) => return Response::error(400, e),
    };
    let text = match validate_text(body.get("text").as_str().unwrap_or("")) {
        Ok(t) => t,
        Err(e) => return Response::error(400, e),
    };
    let message = {
        let mut db = state.db.lock().unwrap();
        if !db.channels.iter().any(|c| c.id == channel_id) {
            return Response::error(404, "No such channel");
        }
        let message = db.add_message(channel_id, author, text, now_ms());
        db.save();
        message
    };
    broadcast(state, &ServerEvent::MessageCreated(message.clone()));
    Response::json(201, message.to_json_string())
}

// ----------------------------------------------------------------------
// Live updates (Server-Sent Events)
// ----------------------------------------------------------------------

fn broadcast(state: &State, event: &ServerEvent) {
    let data = event.to_json_string();
    // Sending fails for apps that disconnected: drop those.
    state
        .listeners
        .lock()
        .unwrap()
        .retain(|listener| listener.send(data.clone()).is_ok());
}

fn stream_events(mut stream: TcpStream, state: &State) {
    use std::io::Write;
    let (sender, receiver): (Sender<String>, Receiver<String>) = mpsc::channel();
    state.listeners.lock().unwrap().push(sender);
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n: connected\n\n";
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    loop {
        let chunk = match receiver.recv_timeout(Duration::from_secs(15)) {
            Ok(data) => format!("data: {data}\n\n"),
            // A comment every 15 seconds keeps proxies from closing the stream
            // and tells us when the browser is gone.
            Err(RecvTimeoutError::Timeout) => ": ping\n\n".to_string(),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if stream
            .write_all(chunk.as_bytes())
            .and_then(|_| stream.flush())
            .is_err()
        {
            return; // The browser closed the page.
        }
    }
}
