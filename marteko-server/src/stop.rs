//! Stops well on Linux and macOS. A cloud sends SIGTERM before it takes a server away:
//! who is being answered still gets the whole answer.

use std::ffi::c_int;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

/// Clouds give a server 30 seconds or a bit more.
const PATIENCE: Duration = Duration::from_secs(25);
const LOOK: Duration = Duration::from_millis(50);
const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;

static STOPPING: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicUsize = AtomicUsize::new(0);

pub fn stopping() -> bool {
    STOPPING.load(SeqCst)
}

/// Someone is being answered for as long as this lives.
pub struct Busy(());

impl Busy {
    pub fn new() -> Busy {
        BUSY.fetch_add(1, SeqCst);
        Busy(())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, SeqCst);
    }
}

extern "C" fn stop(_: c_int) {
    STOPPING.store(true, SeqCst);
}

/// From now on, SIGTERM and Ctrl+C let the answers finish first. In a container this is
/// also needed to stop at all: the first program there does not get the usual ending.
pub fn listen() -> std::io::Result<()> {
    unsafe extern "C" {
        fn signal(number: c_int, handler: extern "C" fn(c_int)) -> usize;
    }
    // SAFETY: `stop` only changes an atomic, which is fine at any moment.
    unsafe {
        signal(SIGTERM, stop);
        signal(SIGINT, stop);
    }
    std::thread::Builder::new().name("stop".into()).spawn(|| {
        while !stopping() {
            std::thread::sleep(LOOK);
        }
        let since = Instant::now();
        while BUSY.load(SeqCst) > 0 && since.elapsed() < PATIENCE {
            std::thread::sleep(LOOK);
        }
        crate::log::flush();
        #[cfg(feature = "telemetry")]
        crate::otlp::flush();
        std::process::exit(0);
    })?;
    Ok(())
}
