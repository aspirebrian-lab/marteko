//! Connections on Windows: a few threads share all of them.
//!
//! Windows does the reading and writing. When a piece is done, it puts a note in
//! a queue (an I/O completion port), and a free thread goes on with that
//! connection. A quiet connection costs a little memory and no thread, and a slow
//! one never keeps a thread busy. Windows wakes one thread per processor, and
//! another one when an answer has to wait for something. An answer that waits for
//! another server keeps no thread at all: see `fibers.rs`.
//!
//! What keeps the `unsafe` code here right:
//! - While Windows reads or writes, the [`Conn`] stays alive: the note that will
//!   come owns one count of its `Arc`.
//! - Meanwhile nobody touches the buffer it uses. `reading` and `writing` say so,
//!   and they only change under the lock of the connection.

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::io;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::windows::io::{AsRawSocket, FromRawSocket, RawSocket};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use crate::fibers;
use crate::http::{Arriving, PATIENCE, Place, Respond, Response, SIGN_OF_LIFE, Step, answer};
use crate::live::Open;

const MAX_CONNECTIONS: usize = 16 * 1024;
/// Windows gets at most this much to send at once, so a slow reader gets
/// [`PATIENCE`] for every piece, and not for everything.
const PIECE: usize = 64 * 1024;
/// After this many requests in a row, another connection gets a turn.
const IN_A_ROW: usize = 64;
/// What Windows keeps about one read or write.
#[repr(C)]
pub(crate) struct Overlapped {
    /// How it went, and how many bytes.
    internal: [usize; 2],
    offset: [u32; 2],
    event: *mut c_void,
}

impl Overlapped {
    pub const fn new() -> Overlapped {
        Overlapped { internal: [0; 2], offset: [0; 2], event: null_mut() }
    }
}

#[repr(C)]
pub(crate) struct Buffer {
    pub length: u32,
    pub start: *mut u8,
}

/// A note in the queue.
#[repr(C)]
struct Entry {
    key: usize,
    what: *mut Overlapped,
    internal: usize,
    bytes: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateIoCompletionPort(file: *mut c_void, port: *mut c_void, key: usize, threads: u32) -> *mut c_void;
    fn GetQueuedCompletionStatusEx(port: *mut c_void, notes: *mut Entry, room: u32, count: *mut u32, wait: u32, alertable: i32) -> i32;
    fn PostQueuedCompletionStatus(port: *mut c_void, bytes: u32, key: usize, what: *mut Overlapped) -> i32;
    fn SetFileCompletionNotificationModes(file: *mut c_void, flags: u8) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn SetProcessPriorityBoost(process: *mut c_void, disable: i32) -> i32;
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    fn WSASocketW(family: i32, kind: i32, protocol: i32, info: *const c_void, group: u32, flags: u32) -> usize;
    fn bind(socket: usize, address: *const c_void, length: i32) -> i32;
    fn listen(socket: usize, waiting: i32) -> i32;
    pub(crate) fn WSARecv(socket: usize, buffers: *const Buffer, count: u32, bytes: *mut u32, flags: *mut u32, what: *mut Overlapped, done: *const c_void) -> i32;
    pub(crate) fn WSASend(socket: usize, buffers: *const Buffer, count: u32, bytes: *mut u32, flags: u32, what: *mut Overlapped, done: *const c_void) -> i32;
}

pub(crate) const IO_PENDING: i32 = 997;
const SKIP_QUEUE_ON_SUCCESS: u8 = 1;
pub(crate) const FOREVER: u32 = u32::MAX;
const INVALID: *mut c_void = -1isize as *mut c_void;

/// The queue of notes.
struct Port(*mut c_void);

// Windows lets every thread use it at the same time. It is never closed.
unsafe impl Send for Port {}
unsafe impl Sync for Port {}

/// What every connection needs.
struct Hub {
    port: Port,
    respond: Box<Respond>,
    begin: Instant,
}

impl Hub {
    /// Milliseconds since the start.
    fn now(&self) -> u64 {
        self.begin.elapsed().as_millis() as u64
    }
}

struct Conn {
    stream: TcpStream,
    hub: Arc<Hub>,
    state: Mutex<State>,
    read: UnsafeCell<Overlapped>,
    write: UnsafeCell<Overlapped>,
    /// When it has to be done with what it is doing.
    late: AtomicU64,
    /// When a live connection needs a sign of life.
    quiet: AtomicU64,
    /// A read or write that is done at once gives no note.
    skips: bool,
    _place: Place,
}

// `read` and `write` belong to Windows while it uses them, and to whoever has the
// lock of `state` when it does not.
unsafe impl Send for Conn {}
unsafe impl Sync for Conn {}

struct State {
    arriving: Arriving,
    /// What must still be sent, from `sent` on.
    out: Vec<u8>,
    sent: usize,
    reading: bool,
    writing: bool,
    /// Nothing comes after `out`.
    last: bool,
    live: Option<Open>,
    gone: bool,
}

/// Why a connection gets a turn.
#[derive(PartialEq)]
enum Note {
    /// There is live news, or it was not done yet.
    Go,
    SignOfLife,
    Read(usize),
    Written(usize),
    Gone,
}

/// How a read or write started.
enum Started {
    Done(usize),
    Later,
    Gone,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Conn {
    fn new(stream: TcpStream, hub: &Arc<Hub>, place: Place) -> io::Result<Arc<Conn>> {
        let empty = || UnsafeCell::new(Overlapped::new());
        stream.set_nodelay(true)?;
        let arriving = Arriving::new(&stream)?;
        let file = stream.as_raw_socket() as *mut c_void;
        // SAFETY: the socket is open; this only changes how notes are given.
        let skips = unsafe { SetFileCompletionNotificationModes(file, SKIP_QUEUE_ON_SUCCESS) } != 0;
        let conn = Arc::new(Conn {
            stream,
            hub: hub.clone(),
            state: Mutex::new(State {
                arriving,
                out: Vec::new(),
                sent: 0,
                reading: false,
                writing: false,
                last: false,
                live: None,
                gone: false,
            }),
            read: empty(),
            write: empty(),
            late: AtomicU64::new(u64::MAX),
            quiet: AtomicU64::new(u64::MAX),
            skips,
            _place: place,
        });
        // SAFETY: both are open. The key is only used while a note owns a count.
        let port = unsafe { CreateIoCompletionPort(file, hub.port.0, conn.key(), 0) };
        if port.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(conn)
    }

    fn key(self: &Arc<Conn>) -> usize {
        Arc::as_ptr(self) as usize
    }

    /// Asks for a turn, for this reason: 0 to go on, 1 for a sign of life.
    fn ask_for_a_turn(self: Arc<Conn>, reason: u32) {
        let port = self.hub.port.0;
        let key = Arc::into_raw(self);
        // SAFETY: the note owns the count that `into_raw` gave away; without a
        // note we take it back.
        unsafe {
            if PostQueuedCompletionStatus(port, reason, key as usize, null_mut()) == 0 {
                drop(Arc::from_raw(key));
            }
        }
    }

    /// Starts a read or write. `run` gives what Windows said.
    fn start(self: &Arc<Conn>, run: impl FnOnce(usize, *mut u32) -> i32) -> Started {
        // For the note that may come.
        let count = Arc::into_raw(self.clone());
        let late = self.hub.now() + PATIENCE.as_millis() as u64;
        self.late.store(late, Ordering::Relaxed);
        let mut bytes = 0;
        let failed = run(self.stream.as_raw_socket() as usize, &mut bytes) != 0;
        let later = if failed {
            io::Error::last_os_error().raw_os_error() == Some(IO_PENDING)
        } else {
            !self.skips
        };
        if later {
            return Started::Later;
        }
        self.late.store(u64::MAX, Ordering::Relaxed);
        // SAFETY: no note will come, so the count is still ours.
        unsafe { drop(Arc::from_raw(count)) };
        if failed { Started::Gone } else { Started::Done(bytes as usize) }
    }

    fn start_read(self: &Arc<Conn>, state: &mut State) -> Started {
        let space = state.arriving.space();
        let buffer = Buffer {
            length: space.len() as u32,
            start: space.as_mut_ptr(),
        };
        // SAFETY: nobody else reads now (`reading` is false), and until the note
        // comes nobody touches `arriving` or `self.read`.
        let started = self.start(|socket, bytes| unsafe {
            WSARecv(socket, &buffer, 1, bytes, &mut 0, self.read.get(), null())
        });
        state.reading = matches!(started, Started::Later);
        started
    }

    fn start_write(self: &Arc<Conn>, state: &mut State) -> Started {
        let piece = &mut state.out[state.sent..];
        let buffer = Buffer {
            length: piece.len().min(PIECE) as u32,
            start: piece.as_mut_ptr(),
        };
        // SAFETY: nobody else writes now (`writing` is false), and until the note
        // comes nobody touches `out` or `self.write`.
        let started = self.start(|socket, bytes| unsafe {
            WSASend(socket, &buffer, 1, bytes, 0, self.write.get(), null())
        });
        state.writing = matches!(started, Started::Later);
        started
    }

    /// Goes on with this connection until it has to wait for something. When
    /// nothing will give it a turn any more, it is dropped, and so closed.
    fn turn(self: &Arc<Conn>, note: Note) {
        let mut state = lock(&self.state);
        let state = &mut *state;
        match note {
            Note::Read(n) => {
                state.reading = false;
                self.late.store(u64::MAX, Ordering::Relaxed);
                state.arrived(n);
            }
            Note::Written(n) => {
                state.writing = false;
                self.late.store(u64::MAX, Ordering::Relaxed);
                state.wrote(n);
            }
            Note::Gone => state.gone = true,
            Note::Go | Note::SignOfLife => {}
        }
        let mut sign_of_life = note == Note::SignOfLife;
        for _ in 0..IN_A_ROW {
            if state.gone {
                return self.leave(state);
            }
            if state.writing {
                return;
            }
            if !state.out.is_empty() {
                match self.start_write(state) {
                    Started::Done(n) => state.wrote(n),
                    Started::Later => return,
                    Started::Gone => state.gone = true,
                }
                continue;
            }
            if state.last {
                return self.leave(state);
            }
            if let Some(open) = &state.live {
                state.last = open.write_news(&mut state.out);
                if state.out.is_empty() && sign_of_life {
                    state.out.extend_from_slice(b":\n\n");
                }
                sign_of_life = false;
                if !state.out.is_empty() || state.last {
                    let quiet = self.hub.now() + SIGN_OF_LIFE.as_millis() as u64;
                    self.quiet.store(quiet, Ordering::Relaxed);
                    continue;
                }
            }
            // A page that listens says nothing more, but this is how we hear
            // that it left.
            if state.reading {
                self.late.store(u64::MAX, Ordering::Relaxed);
                return;
            }
            if state.live.is_none() {
                match state.arriving.next() {
                    Step::More => {}
                    step => {
                        let response = answer(&step, &*self.hub.respond, &mut state.out);
                        state.last = response.last;
                        if let Some(open) = response.live {
                            self.listen(&open);
                            state.live = Some(open);
                        }
                        continue;
                    }
                }
            }
            match self.start_read(state) {
                Started::Done(n) => state.arrived(n),
                Started::Later => {
                    if state.live.is_some() {
                        self.late.store(u64::MAX, Ordering::Relaxed);
                    }
                    return;
                }
                Started::Gone => state.gone = true,
            }
        }
        self.clone().ask_for_a_turn(0);
    }

    /// From now on, news gives this connection a turn.
    fn listen(self: &Arc<Conn>, open: &Open) {
        let quiet = self.hub.now() + SIGN_OF_LIFE.as_millis() as u64;
        self.quiet.store(quiet, Ordering::Relaxed);
        // Weak: the connection owns `open`, so this must not own the connection.
        let me: Weak<Conn> = Arc::downgrade(self);
        open.when_news(Box::new(move || {
            if let Some(me) = me.upgrade() {
                me.ask_for_a_turn(0);
            }
        }));
    }

    fn leave(&self, state: &mut State) {
        state.gone = true;
        // Nobody has to make news for it any more.
        state.live = None;
        // Stops a read that still waits: its note lets go of the connection.
        if state.reading || state.writing {
            let _ = self.stream.shutdown(Shutdown::Both);
        }
    }
}

impl State {
    fn arrived(&mut self, n: usize) {
        if n == 0 {
            self.gone = true;
        } else if self.live.is_none() {
            self.arriving.arrived(n);
        }
    }

    fn wrote(&mut self, n: usize) {
        self.sent += n;
        if n == 0 {
            self.gone = true;
        } else if self.sent >= self.out.len() {
            self.sent = 0;
            self.out.clear();
            self.out.shrink_to(PIECE);
        }
    }
}

/// One of the threads that share the connections.
fn work(hub: &Hub) {
    let mut busy = false;
    loop {
        // First whoever heard from another server.
        fibers::go_on(busy);
        let mut note = Entry { key: 0, what: null_mut(), internal: 0, bytes: 0 };
        let wait = fibers::patience();
        // SAFETY: all of them are ours, and the port is never closed.
        busy = unsafe { GetQueuedCompletionStatusEx(hub.port.0, &mut note, 1, &mut 0, wait, 1) } != 0;
        if !busy || note.key == 0 {
            continue;
        }
        let Entry { key, what, bytes, .. } = note;
        // SAFETY: every note owns one count of the connection that its key names.
        let conn = unsafe { Arc::from_raw(key as *const Conn) };
        // SAFETY: Windows is done with it.
        let good = what.is_null() || unsafe { (*what).internal[0] } == 0;
        let note = if what.is_null() {
            if bytes == 0 { Note::Go } else { Note::SignOfLife }
        } else if what == conn.read.get() {
            if !good {
                lock(&conn.state).reading = false;
            }
            if good { Note::Read(bytes as usize) } else { Note::Gone }
        } else {
            if !good {
                lock(&conn.state).writing = false;
            }
            if good { Note::Written(bytes as usize) } else { Note::Gone }
        };
        conn.turn(note);
    }
}

/// Closes connections that take too long, and gives quiet ones a sign of life.
fn watch(hub: &Hub, all: &Mutex<Vec<Weak<Conn>>>) {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let now = hub.now();
        let mut ready = Vec::new();
        lock(all).retain(|conn| {
            let Some(conn) = conn.upgrade() else {
                return false;
            };
            if conn.late.load(Ordering::Relaxed) <= now || conn.quiet.load(Ordering::Relaxed) <= now {
                ready.push(conn);
            }
            true
        });
        for conn in ready {
            if conn.late.load(Ordering::Relaxed) <= now {
                let _ = conn.stream.shutdown(Shutdown::Both);
            } else {
                let next = now + SIGN_OF_LIFE.as_millis() as u64;
                conn.quiet.store(next, Ordering::Relaxed);
                conn.ask_for_a_turn(1);
            }
        }
    }
}

/// Like `TcpListener::bind`, but more visitors can come at the same moment. Rust lets
/// 128 of them wait at the door. The others try again after half a second.
pub(crate) fn open(at: SocketAddr) -> io::Result<TcpListener> {
    const STREAM: i32 = 1;
    const TCP: i32 = 6;
    const OVERLAPPED: u32 = 1;
    const NOT_FOR_CHILDREN: u32 = 0x80;
    /// `SOMAXCONN_HINT` of Windows.
    const WAITING: i32 = -4096;
    const NONE: usize = usize::MAX;
    // As `SOCKADDR_IN` and `SOCKADDR_IN6` of Windows.
    let mut address = Vec::with_capacity(28);
    let port = at.port().to_be_bytes();
    let family = match at {
        SocketAddr::V4(v4) => {
            address.extend([&2u16.to_ne_bytes()[..], &port, &v4.ip().octets(), &[0; 8]].concat());
            2
        }
        SocketAddr::V6(v6) => {
            let (flow, scope) = (v6.flowinfo().to_ne_bytes(), v6.scope_id().to_ne_bytes());
            address.extend([&23u16.to_ne_bytes()[..], &port, &flow, &v6.ip().octets(), &scope].concat());
            23
        }
    };
    // Rust gets the network ready the first time that it is used.
    drop(std::net::UdpSocket::bind("127.0.0.1:0"));
    // SAFETY: `address` has the form that belongs to `family`. The socket is only ours,
    // and from `from_raw_socket` on, it closes by itself.
    unsafe {
        let socket = WSASocketW(family, STREAM, TCP, null(), 0, OVERLAPPED | NOT_FOR_CHILDREN);
        if socket == NONE {
            return Err(io::Error::last_os_error());
        }
        let listener = TcpListener::from_raw_socket(socket as RawSocket);
        if bind(socket, address.as_ptr().cast(), address.len() as i32) != 0 || listen(socket, WAITING) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(listener)
    }
}

/// Answers everyone who connects, forever.
pub fn run(listener: &TcpListener, respond: Box<Respond>) -> io::Result<()> {
    let processors = std::thread::available_parallelism().map_or(4, |n| n.get());
    // SAFETY: makes a new port, or gives null.
    let port = unsafe { CreateIoCompletionPort(INVALID, null_mut(), 0, processors as u32) };
    if port.is_null() {
        return Err(io::Error::last_os_error());
    }
    // Windows lets a thread that just woke up go first. With a very busy computer
    // the same ones would keep waking each other up, and others wait for seconds.
    // SAFETY: only changes a setting of this program. Without it we still work.
    unsafe { SetProcessPriorityBoost(GetCurrentProcess(), 1) };

    let hub = Arc::new(Hub { port: Port(port), respond, begin: Instant::now() });
    // More threads than processors: answers may have to wait for the database.
    for i in 0..(processors * 4).max(64) {
        let hub = hub.clone();
        match std::thread::Builder::new().spawn(move || fibers::start(move || work(&hub))) {
            Err(e) if i == 0 => return Err(e),
            _ => {}
        }
    }
    let all = Arc::new(Mutex::new(Vec::new()));
    let (watched, watching) = (all.clone(), hub.clone());
    std::thread::Builder::new().spawn(move || watch(&watching, &watched))?;

    let places = Arc::default();
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            // Too many open files, for example: give it a moment.
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        let place = Place::take(&places);
        let full = place.number >= MAX_CONNECTIONS;
        // A visitor who left already is not a problem of the server.
        let Ok(conn) = Conn::new(stream, &hub, place) else {
            continue;
        };
        if full {
            let mut state = lock(&conn.state);
            Response::too_busy().write(&mut state.out, false, false);
            state.last = true;
        }
        lock(&all).push(Arc::downgrade(&conn));
        conn.ask_for_a_turn(0);
    }
    Ok(())
}
