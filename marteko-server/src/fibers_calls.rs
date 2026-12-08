//! What a fiber can wait for when it asks another server something.

use std::net::TcpStream;
use std::os::windows::io::AsRawSocket;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use super::*;
use crate::shared::{Buffer, IO_PENDING, WSARecv, WSASend};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> *mut c_void;
    fn QueueUserAPC(run: unsafe extern "system" fn(usize), thread: *mut c_void, given: usize) -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

const THREAD_SET_CONTEXT: u32 = 0x10;

type Done = unsafe extern "system" fn(error: u32, bytes: u32, what: *mut Overlapped, flags: u32);
type Start = unsafe extern "system" fn(usize, *const Buffer, *mut Overlapped, Done) -> i32;

/// Windows is done with a read or write.
unsafe extern "system" fn done(error: u32, bytes: u32, what: *mut Overlapped, _: u32) {
    // SAFETY: it is the first field of an `Op`, and whoever owns that still waits.
    unsafe { &*what.cast::<Op>() }.finish(error as i32, bytes as usize);
}

/// Another thread is done with something.
unsafe extern "system" fn done_elsewhere(op: usize) {
    // SAFETY: as above.
    unsafe { &*(op as *const Op) }.finish(0, 0);
}

unsafe extern "system" fn receive(socket: usize, buffer: *const Buffer, what: *mut Overlapped, done: Done) -> i32 {
    // SAFETY: as the one who calls it says.
    unsafe { WSARecv(socket, buffer, 1, null_mut(), &mut 0, what, done as *const c_void) }
}

unsafe extern "system" fn send(socket: usize, buffer: *const Buffer, what: *mut Overlapped, done: Done) -> i32 {
    // SAFETY: as the one who calls it says.
    unsafe { WSASend(socket, buffer, 1, null_mut(), 0, what, done as *const c_void) }
}

fn transfer(stream: &TcpStream, start: *mut u8, length: usize, until: Instant, run: Start) -> io::Result<usize> {
    let buffer = Buffer { length: u32::try_from(length).unwrap_or(u32::MAX), start };
    together::go_on();
    let socket = stream.as_raw_socket();
    let op = Op::new(socket as *mut c_void);
    // SAFETY: the buffer and `op` stay here until `wait` is done, and that is when
    // Windows does not need them any more.
    if unsafe { run(socket as usize, &buffer, op.overlapped.get(), done) } != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(IO_PENDING) {
            return Err(error);
        }
    }
    op.wait(Some(until))
}

/// Reads what comes first. 0: the other side is done.
pub(crate) fn read(stream: &TcpStream, into: &mut [u8], until: Instant) -> io::Result<usize> {
    transfer(stream, into.as_mut_ptr(), into.len(), until, receive)
}

/// Writes as much as fits.
pub(crate) fn write(mut stream: &TcpStream, bytes: &[u8], until: Instant) -> io::Result<usize> {
    // Windows almost always has room for it.
    match io::Write::write(&mut stream, bytes) {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
            transfer(stream, bytes.as_ptr().cast_mut(), bytes.len(), until, send)
        }
        sent => sent,
    }
}

/// Does something that Windows can only do while a thread waits, on another thread.
pub(crate) fn elsewhere<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    together::go_on();
    if HERE.with(|here| here.work.borrow().is_none()) {
        return work();
    }
    struct Shared<T, F> {
        op: Op,
        /// What to do, and then what came out of it.
        work: UnsafeCell<Option<F>>,
        out: UnsafeCell<Option<std::thread::Result<T>>>,
        thread: u32,
    }
    unsafe fn run<T, F: FnOnce() -> T>(shared: usize) {
        // SAFETY: the fiber waits until `done_elsewhere`, and does not look at it.
        unsafe {
            let shared = shared as *const Shared<T, F>;
            let work = (*(*shared).work.get()).take().expect("it runs once");
            *(*shared).out.get() = Some(catch_unwind(AssertUnwindSafe(work)));
            let op = &raw const (*shared).op as usize;
            // The thread never stops, so both of these work, or the computer is out
            // of memory: then the answer waits forever, but nothing breaks.
            let thread = OpenThread(THREAD_SET_CONTEXT, 0, (*shared).thread);
            QueueUserAPC(done_elsewhere, thread, op);
            CloseHandle(thread);
        }
    }
    fn runner<T, F: FnOnce() -> T>(_: &Shared<T, F>) -> unsafe fn(usize) {
        run::<T, F>
    }
    let shared = Shared {
        op: Op::new(null_mut()),
        work: UnsafeCell::new(Some(work)),
        out: UnsafeCell::new(None),
        // SAFETY: only gives a number.
        thread: unsafe { GetCurrentThreadId() },
    };
    let (run, at) = (runner(&shared), &raw const shared as usize);
    // SAFETY: `shared` stays here until it is done, and `work` and `T` can go to
    // another thread.
    match std::thread::Builder::new().spawn(move || unsafe { run(at) }) {
        Ok(_) => {
            let waited = shared.op.wait(None);
            debug_assert!(waited.is_ok());
        }
        Err(_) => {
            let work = shared.work.into_inner().expect("nobody did it");
            return work();
        }
    }
    match shared.out.into_inner().expect("it is done") {
        Ok(out) => out,
        Err(panic) => resume_unwind(panic),
    }
}

/// Lets a fiber wait until another thread rings.
#[cfg(feature = "bell")]
pub(crate) struct Bell {
    op: Op,
    thread: u32,
}

// SAFETY: only the thread that made it uses `op`. The others only tell that thread to do so.
#[cfg(feature = "bell")]
unsafe impl Send for Bell {}
#[cfg(feature = "bell")]
unsafe impl Sync for Bell {}

#[cfg(feature = "bell")]
impl Bell {
    /// For this thread.
    pub(crate) fn new() -> Bell {
        // SAFETY: only gives a number.
        Bell { op: Op::new(null_mut()), thread: unsafe { GetCurrentThreadId() } }
    }

    /// Once. The one who waits keeps it until this is heard.
    pub(crate) fn ring(&self) {
        // SAFETY: `wait` goes on after `done_elsewhere`, and not before.
        unsafe {
            let thread = OpenThread(THREAD_SET_CONTEXT, 0, self.thread);
            QueueUserAPC(done_elsewhere, thread, &raw const self.op as usize);
            CloseHandle(thread);
        }
    }

    pub(crate) fn wait(&self) {
        let waited = self.op.wait(None);
        debug_assert!(waited.is_ok());
    }
}
