//! Connections on other systems than Windows and Linux: one thread for each.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::http::{Arriving, PATIENCE, Place, Respond, Response, SIGN_OF_LIFE, Step, answer};
use crate::live::Open;

const MAX_CONNECTIONS: usize = 1024;

/// Answers everyone who connects, forever.
pub fn run(listener: &TcpListener, respond: Box<Respond>) -> io::Result<()> {
    let respond: Arc<Respond> = respond.into();
    let places = Arc::default();
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            // Too many open files, for example: give it a moment.
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        #[cfg(not(windows))]
        if crate::stop::stopping() {
            continue;
        }
        let place = Place::take(&places);
        let respond = respond.clone();
        let spawned = std::thread::Builder::new().spawn(move || {
            // A visitor who leaves halfway is not a problem of the server.
            let _ = connection(&stream, &*respond, place.number >= MAX_CONNECTIONS);
            drop(place);
        });
        if let Err(e) = spawned {
            crate::log::error(format_args!("cannot start a thread for a visitor: {e}"));
        }
    }
    Ok(())
}

fn connection(mut stream: &TcpStream, respond: &Respond, full: bool) -> io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    stream.set_nodelay(true)?;
    let mut out = Vec::new();
    if full {
        Response::too_busy().write(&mut out, false, false);
        return stream.write_all(&out);
    }
    let mut arriving = Arriving::new(stream)?;
    loop {
        let step = arriving.next();
        if matches!(step, Step::More) {
            let n = stream.read(arriving.space())?;
            if n == 0 {
                return Ok(());
            }
            arriving.arrived(n);
            continue;
        }
        #[cfg(not(windows))]
        let busy = crate::stop::Busy::new();
        let response = answer(&step, respond, &mut out);
        // In one go, so it fits in as few packets as possible.
        stream.write_all(&out)?;
        out.clear();
        #[cfg(not(windows))]
        drop(busy);
        if let Some(open) = response.live {
            return send_news(&open, stream);
        }
        if response.last {
            return Ok(());
        }
    }
}

/// Writes news when there is some, until the other side leaves or is too slow.
fn send_news(open: &Open, mut stream: &TcpStream) -> io::Result<()> {
    let me = std::thread::current();
    open.when_news(Box::new(move || me.unpark()));
    let mut out = Vec::new();
    let mut quiet = Instant::now();
    loop {
        let last = open.write_news(&mut out);
        if out.is_empty() && !last {
            // It can also wake up for news that was written already.
            let left = SIGN_OF_LIFE.saturating_sub(quiet.elapsed());
            if !left.is_zero() {
                std::thread::park_timeout(left);
                continue;
            }
            out.extend_from_slice(b":\n\n");
        }
        stream.write_all(&out)?;
        out.clear();
        quiet = Instant::now();
        if last {
            return Ok(());
        }
    }
}
