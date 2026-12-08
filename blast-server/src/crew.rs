//! Connections on Linux: a thread for who is busy, and none for who is quiet.
//!
//! Nothing is faster there than a thread that waits for the next request of one visitor.
//! But a thread for everyone who only has a page open costs too much. So a connection that
//! is quiet for a moment goes to a [`Watcher`], which waits for thousands of them at once
//! (with epoll). When something arrives, a thread of the [`Crew`] goes on with it.
//! Connections for live news stay with the watcher, which also writes to them.

use std::collections::{HashMap, VecDeque};
use std::ffi::{c_int, c_ulong};
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Once, PoisonError};
use std::time::{Duration, Instant};

use crate::http::{Arriving, PATIENCE, Place, Respond, Response, SIGN_OF_LIFE, Step, answer};
use crate::live::Open;

const MAX_CONNECTIONS: usize = 16 * 1024;
/// So many answers can wait for something at the same time.
const MAX_THREADS: usize = 4096;
/// With more busy threads than this, they do not wait for the next request.
const MAX_STAYING: usize = 1024;
/// How long a thread waits for the next request, before the watcher does.
const STAY: Duration = Duration::from_secs(1);
/// How long a thread without work stays.
const FREE: Duration = Duration::from_secs(10);
const MAX_WATCHERS: usize = 4;
/// Every connection is a file for Linux, and so is every one to another server.
const FILES: u64 = 64 * 1024;
const KEEP_SPACE: usize = 64 * 1024;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Conn {
    stream: TcpStream,
    arriving: Arriving,
    watcher: Arc<Watcher>,
    _place: Place,
}

/// What a thread did with a connection.
enum Left {
    Closed,
    Quiet,
    Live(Open),
}

/// The threads that answer.
struct Crew {
    respond: Box<Respond>,
    state: Mutex<Work>,
    more: Condvar,
    /// How many threads have a connection now.
    busy: AtomicUsize,
}

#[derive(Default)]
struct Work {
    waiting: VecDeque<Box<Conn>>,
    threads: usize,
    /// How many of them have nothing to do.
    free: usize,
}

impl Crew {
    fn give(self: &Arc<Self>, conn: Box<Conn>) {
        let mut state = lock(&self.state);
        state.waiting.push_back(conn);
        if state.free >= state.waiting.len() {
            drop(state);
            return self.more.notify_one();
        }
        if state.threads >= MAX_THREADS {
            return;
        }
        state.threads += 1;
        drop(state);
        let crew = self.clone();
        if let Err(e) = std::thread::Builder::new().spawn(move || crew.work()) {
            static TOLD: Once = Once::new();
            TOLD.call_once(|| crate::log::error(format_args!("cannot start a thread for a visitor: {e}")));
            let mut state = lock(&self.state);
            state.threads -= 1;
            // The others will do it later, when there are others.
            if state.threads == 0 {
                let nobody = std::mem::take(&mut state.waiting);
                drop(state);
                drop(nobody);
            }
        }
    }

    /// The next connection, or `None` when there is nothing to do for a while.
    fn next(&self) -> Option<Box<Conn>> {
        let mut state = lock(&self.state);
        let until = Instant::now() + FREE;
        loop {
            if let Some(conn) = state.waiting.pop_front() {
                return Some(conn);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                state.threads -= 1;
                return None;
            }
            state.free += 1;
            state = self.more.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner).0;
            state.free -= 1;
        }
    }

    fn work(&self) {
        let mut out = Vec::new();
        while let Some(mut conn) = self.next() {
            self.busy.fetch_add(1, Relaxed);
            // A visitor who leaves halfway is not a problem of the server.
            let left = self.answer(&mut conn, &mut out).unwrap_or(Left::Closed);
            self.busy.fetch_sub(1, Relaxed);
            out.clear();
            out.shrink_to(KEEP_SPACE);
            let open = match left {
                Left::Closed => continue,
                Left::Quiet => None,
                Left::Live(open) => Some(open),
            };
            let watcher = conn.watcher.clone();
            watcher.tell(Message::Watch(conn, open));
        }
    }

    /// Answers until it is quiet.
    fn answer(&self, conn: &mut Conn, out: &mut Vec<u8>) -> io::Result<Left> {
        let mut stream = &conn.stream;
        // The first time there is something to read, or it is a new visitor.
        let mut first = true;
        loop {
            let step = conn.arriving.next();
            if matches!(step, Step::More) {
                if !first && self.busy.load(Relaxed) > MAX_STAYING {
                    return Ok(Left::Quiet);
                }
                first = false;
                match stream.read(conn.arriving.space()) {
                    Ok(0) => return Ok(Left::Closed),
                    Ok(n) => conn.arriving.arrived(n),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(Left::Quiet),
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
                continue;
            }
            let busy = crate::stop::Busy::new();
            let after = answer(&step, &*self.respond, out);
            // In one go, so it fits in as few packets as possible.
            stream.write_all(out)?;
            out.clear();
            drop(busy);
            if let Some(open) = after.live {
                return Ok(Left::Live(open));
            }
            if after.last {
                return Ok(Left::Closed);
            }
        }
    }
}

/// As `epoll_event` of Linux.
#[repr(C)]
#[cfg_attr(target_arch = "x86_64", repr(packed))]
#[derive(Clone, Copy)]
struct Event {
    what: u32,
    key: u64,
}

/// As `rlimit` of Linux.
#[repr(C)]
struct Limit {
    now: u64,
    most: u64,
}

unsafe extern "C" {
    fn epoll_create1(flags: c_int) -> c_int;
    fn epoll_ctl(epoll: c_int, change: c_int, file: c_int, event: *mut Event) -> c_int;
    fn epoll_wait(epoll: c_int, events: *mut Event, room: c_int, milliseconds: c_int) -> c_int;
    fn prctl(what: c_int, ...) -> c_int;
    fn eventfd(start: u32, flags: c_int) -> c_int;
    #[cfg_attr(target_env = "gnu", link_name = "getrlimit64")]
    fn getrlimit(what: c_int, limit: *mut Limit) -> c_int;
    #[cfg_attr(target_env = "gnu", link_name = "setrlimit64")]
    fn setrlimit(what: c_int, limit: *const Limit) -> c_int;
}

const ADD: c_int = 1;
const REMOVE: c_int = 2;
const CHANGE: c_int = 3;
const CAN_READ: u32 = 0x1;
const CAN_WRITE: u32 = 0x4;
const LEFT: u32 = 0x2000;
const CLOSE_ON_EXEC: c_int = 0o2000000;
const NO_WAITING: c_int = 0o4000;
/// The key of the bell. Connections start after it.
const BELL: u64 = 0;

enum Message {
    /// With an `Open`, it is for live news.
    Watch(Box<Conn>, Option<Open>),
    /// There is news for this one.
    News(u64),
}

/// Waits for many connections at once.
struct Watcher {
    epoll: OwnedFd,
    /// Wakes the watcher for what is in `inbox`.
    bell: File,
    inbox: Mutex<Vec<Message>>,
}

struct Watched {
    conn: Box<Conn>,
    live: Option<Live>,
    /// When it is too late, or when live news needs a sign of life.
    until: Instant,
}

struct Live {
    open: Open,
    out: Vec<u8>,
    sent: usize,
    /// The other side does not read fast enough.
    stuck: bool,
}

impl Watcher {
    fn new() -> io::Result<Watcher> {
        // SAFETY: both give a new file that is only ours, or -1.
        let (epoll, bell) = unsafe {
            let epoll = own(epoll_create1(CLOSE_ON_EXEC))?;
            (epoll, own(eventfd(0, CLOSE_ON_EXEC | NO_WAITING))?)
        };
        let watcher = Watcher { epoll, bell: bell.into(), inbox: Mutex::default() };
        watcher.change(ADD, &watcher.bell, CAN_READ, BELL)?;
        Ok(watcher)
    }

    fn change(&self, change: c_int, file: &impl AsRawFd, what: u32, key: u64) -> io::Result<()> {
        let mut event = Event { what, key };
        // SAFETY: both files are open, and Linux copies the event.
        match unsafe { epoll_ctl(self.epoll.as_raw_fd(), change, file.as_raw_fd(), &mut event) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// Never waits.
    fn tell(&self, message: Message) {
        let mut inbox = lock(&self.inbox);
        inbox.push(message);
        let first = inbox.len() == 1;
        drop(inbox);
        if first {
            // It only fails when the bell rings already.
            let _ = (&self.bell).write(&1u64.to_ne_bytes());
        }
    }

    fn watch(self: &Arc<Self>, crew: &Arc<Crew>) {
        let mut all: HashMap<u64, Watched> = HashMap::new();
        let mut last_key = BELL;
        let mut events = [Event { what: 0, key: 0 }; 256];
        let mut look = Instant::now();
        loop {
            let wait = if all.is_empty() { -1 } else { 1000 };
            // SAFETY: there is room for so many events.
            let count = unsafe {
                epoll_wait(self.epoll.as_raw_fd(), events.as_mut_ptr(), events.len() as c_int, wait)
            };
            // Less than 0: a signal came in between.
            for event in &events[..count.max(0) as usize] {
                let (what, key) = (event.what, event.key);
                if key == BELL {
                    // Silent first: who comes after this rings again.
                    let _ = (&self.bell).read(&mut [0; 8]);
                    // Not locked below: who sends news has the lock of a mailbox, and needs this one.
                    let inbox = std::mem::take(&mut *lock(&self.inbox));
                    for message in inbox {
                        match message {
                            Message::Watch(conn, open) => {
                                last_key += 1;
                                if let Some(watched) = self.start(last_key, conn, open) {
                                    all.insert(last_key, watched);
                                }
                            }
                            Message::News(key) => {
                                self.go_on(&mut all, key, Watched::write);
                            }
                        }
                    }
                } else if all.get(&key).is_some_and(|w| w.live.is_none()) {
                    if let Some(Watched { conn, .. }) = all.remove(&key)
                        && self.change(REMOVE, &conn.stream, 0, key).is_ok()
                    {
                        crew.give(conn);
                    }
                } else {
                    self.go_on(&mut all, key, |w| {
                        let here = what & !CAN_WRITE == 0 || w.still_here();
                        here && (what & CAN_WRITE == 0 || w.write())
                    });
                }
            }
            if look.elapsed() >= Duration::from_secs(1) {
                look = Instant::now();
                let late: Vec<u64> = all.iter().filter(|(_, w)| w.until <= look).map(|(key, _)| *key).collect();
                for key in late {
                    self.go_on(&mut all, key, Watched::sign_of_life);
                }
            }
        }
    }

    fn start(self: &Arc<Self>, key: u64, mut conn: Box<Conn>, open: Option<Open>) -> Option<Watched> {
        let live = open.is_some();
        if live {
            conn.stream.set_nonblocking(true).ok()?;
        }
        conn.arriving.rest();
        self.change(ADD, &conn.stream, CAN_READ | LEFT, key).ok()?;
        let until = Instant::now() + if live { SIGN_OF_LIFE } else { PATIENCE };
        let live = open.map(|open| {
            let me = self.clone();
            open.when_news(Box::new(move || me.tell(Message::News(key))));
            Live { open, out: Vec::new(), sent: 0, stuck: false }
        });
        let mut watched = Watched { conn, live, until };
        // There can be news from before.
        self.run(key, &mut watched, Watched::write).then_some(watched)
    }

    /// Does something with one connection. It closes when that gives false.
    fn go_on(&self, all: &mut HashMap<u64, Watched>, key: u64, run: impl FnOnce(&mut Watched) -> bool) {
        // It can be closed already.
        if let Some(watched) = all.get_mut(&key)
            && !self.run(key, watched, run)
        {
            all.remove(&key);
        }
    }

    fn run(&self, key: u64, watched: &mut Watched, run: impl FnOnce(&mut Watched) -> bool) -> bool {
        let stuck = watched.stuck();
        if !run(watched) {
            return false;
        }
        let now = watched.stuck();
        let what = CAN_READ | LEFT | if now { CAN_WRITE } else { 0 };
        now == stuck || self.change(CHANGE, &watched.conn.stream, what, key).is_ok()
    }
}

/// These give false when the connection must close.
impl Watched {
    fn stuck(&self) -> bool {
        self.live.as_ref().is_some_and(|l| l.stuck)
    }

    /// Who listens has nothing more to say, so this only looks whether they left.
    fn still_here(&mut self) -> bool {
        match (&self.conn.stream).read(&mut [0; 1024]) {
            Ok(n) => n > 0,
            Err(e) => matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted),
        }
    }

    /// Writes all the news that fits.
    fn write(&mut self) -> bool {
        let Some(live) = &mut self.live else {
            return true;
        };
        let mut last = false;
        loop {
            if live.sent == live.out.len() {
                live.out.clear();
                live.sent = 0;
                live.stuck = false;
                if last {
                    return false;
                }
                // Only now: with too much news in the mailbox, the connection closes.
                last = live.open.write_news(&mut live.out);
                if live.out.is_empty() {
                    live.out.shrink_to(1024);
                    return !last;
                }
            }
            match (&self.conn.stream).write(&live.out[live.sent..]) {
                Ok(0) => return false,
                Ok(n) => {
                    live.sent += n;
                    self.until = Instant::now() + SIGN_OF_LIFE;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if !live.stuck {
                        live.stuck = true;
                        self.until = Instant::now() + PATIENCE;
                    }
                    // Closed in the meantime: the mailbox says so again.
                    return true;
                }
                Err(_) => return false,
            }
        }
    }

    fn sign_of_life(&mut self) -> bool {
        match &mut self.live {
            Some(live) if !live.stuck => {
                live.out.extend_from_slice(b":\n\n");
                self.write()
            }
            _ => false,
        }
    }
}

/// A file that Linux just gave.
///
/// # Safety
/// Nobody else may have it.
unsafe fn own(file: c_int) -> io::Result<OwnedFd> {
    if file < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as the one who calls it says.
    Ok(unsafe { OwnedFd::from_raw_fd(file) })
}

/// Linux can give memory in blocks of 2 MB. With many threads that each need a little, it
/// uses eight times as much.
fn small_blocks() {
    const NO_HUGE_PAGES: c_int = 41;
    let (yes, no) = (1 as c_ulong, 0 as c_ulong);
    // SAFETY: only changes a setting of this program. Without it we still work.
    unsafe { prctl(NO_HUGE_PAGES, yes, no, no, no) };
}

/// Linux often starts a program with room for 1024 files, but it may ask for more.
fn more_files() {
    const FILES_OPEN: c_int = if cfg!(any(target_arch = "mips", target_arch = "mips64")) { 5 } else { 7 };
    let mut limit = Limit { now: 0, most: 0 };
    // SAFETY: the form is right on every Linux. When it fails, nothing changes.
    unsafe {
        if getrlimit(FILES_OPEN, &mut limit) == 0 && limit.now < FILES {
            limit.now = limit.most.min(FILES);
            setrlimit(FILES_OPEN, &limit);
        }
    }
}

/// Answers everyone who connects, forever.
pub fn run(listener: &TcpListener, respond: Box<Respond>) -> io::Result<()> {
    more_files();
    small_blocks();
    let crew = Arc::new(Crew { respond, state: Mutex::default(), more: Condvar::new(), busy: AtomicUsize::new(0) });
    let processors = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut watchers = Vec::new();
    for _ in 0..processors.min(MAX_WATCHERS) {
        let watcher = Arc::new(Watcher::new()?);
        watchers.push(watcher.clone());
        let crew = crew.clone();
        std::thread::Builder::new().spawn(move || watcher.watch(&crew))?;
    }
    let places = Arc::default();
    for (stream, watcher) in listener.incoming().zip(watchers.iter().cycle()) {
        let Ok(stream) = stream else {
            // Too many open files, for example: give it a moment.
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        if crate::stop::stopping() {
            continue;
        }
        let place = Place::take(&places);
        // A visitor who left already is not a problem of the server.
        let _ = welcome(stream, place, watcher).map(|conn| conn.map(|conn| crew.give(conn)));
    }
    Ok(())
}

fn welcome(mut stream: TcpStream, place: Place, watcher: &Arc<Watcher>) -> io::Result<Option<Box<Conn>>> {
    if place.number >= MAX_CONNECTIONS {
        let mut out = Vec::new();
        Response::too_busy().write(&mut out, false, false);
        stream.set_nonblocking(true)?;
        stream.write_all(&out)?;
        return Ok(None);
    }
    stream.set_read_timeout(Some(STAY))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    stream.set_nodelay(true)?;
    let arriving = Arriving::new(&stream)?;
    Ok(Some(Box::new(Conn { stream, arriving, watcher: watcher.clone(), _place: place })))
}
