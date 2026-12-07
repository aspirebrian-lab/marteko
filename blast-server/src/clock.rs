//! `every 5 minutes` and `every day at 03:00`: work that starts by itself.
//!
//! Every block has its own thread, which sleeps most of the time. So a block never
//! runs twice at once, and one that takes long does not hold up another one.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::{App, Kept, log, start_again, trace};

/// One `every` block.
pub struct Job<S> {
    /// "every 5 minutes (clean.blast, line 3)"
    pub name: &'static str,
    pub when: When,
    pub run: fn(&Kept<S>) -> Result<(), String>,
}

#[derive(Clone, Copy)]
pub enum When {
    /// After this many seconds, again and again.
    Every(u64),
    /// Once a day, at this second of the day on the clock of this computer.
    At(u32),
}

/// Starts the clock of every block.
pub(crate) fn start<S: Send + Sync + 'static>(app: &Arc<App<S>>) -> Result<(), String> {
    for i in 0..app.server.jobs.len() {
        let app = app.clone();
        let work = move || {
            let job = &app.server.jobs[i];
            let run = || run(job, &app.kept);
            match job.when {
                When::Every(seconds) => repeat(Duration::from_secs(seconds), run),
                When::At(second) => daily(second, run),
            }
        };
        std::thread::Builder::new()
            .spawn(work)
            .map_err(|e| format!("Cannot start a thread for an `every` block: {e}"))?;
    }
    Ok(())
}

/// Whatever goes wrong, the next time comes.
fn run<S>(job: &Job<S>, kept: &Kept<S>) {
    trace::job(job.name, || match catch_unwind(AssertUnwindSafe(|| start_again(|| (job.run)(kept)))) {
        Ok(Ok(())) => true,
        Ok(Err(message)) => {
            log::error(format_args!("{message}"));
            false
        }
        // The line about it is there already.
        Err(_) => false,
    });
}

fn repeat(time: Duration, run: impl Fn()) {
    let mut next = Instant::now() + time;
    loop {
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        run();
        next = after(next, time, Instant::now());
    }
}

/// The next time after `now`. What was missed is not done later.
fn after(last: Instant, time: Duration, now: Instant) -> Instant {
    let missed = now.saturating_duration_since(last).as_secs() / time.as_secs();
    last + Duration::from_secs(time.as_secs() * (missed + 1))
}

fn daily(second: u32, run: impl Fn()) {
    let mut day = Daily::new(second, local_time());
    loop {
        match day.wait(local_time()) {
            0 => run(),
            seconds => std::thread::sleep(Duration::from_secs(seconds)),
        }
    }
}

/// Looks at the clock every minute, so it is also right when the clock changes: for
/// summer time, or because it was wrong.
struct Daily {
    second: u32,
    /// The last day that it ran.
    done: i64,
}

impl Daily {
    /// When it is too late for today, tomorrow is the first time.
    fn new(second: u32, (day, now): (i64, u32)) -> Daily {
        Daily { second, done: if now >= second { day } else { day - 1 } }
    }

    /// How many seconds to wait before looking again. 0: it is time.
    fn wait(&mut self, (day, now): (i64, u32)) -> u64 {
        if day > self.done && now >= self.second {
            self.done = day;
            return 0;
        }
        match self.second.checked_sub(now) {
            Some(left) if left > 0 => left.min(60).into(),
            // Until midnight, when a new day starts.
            _ => (24 * 60 * 60 - now.min(24 * 60 * 60 - 1)).min(60).into(),
        }
    }
}

/// A number that goes up every day, and the second of the day.
fn day_and_second(year: i32, month: i32, day: i32, time: [i32; 3]) -> (i64, u32) {
    let number = (i64::from(year) * 12 + i64::from(month)) * 31 + i64::from(day);
    // A leap second counts as the one before it.
    let second = time[0] * 3600 + time[1] * 60 + time[2].min(59);
    (number, second as u32)
}

#[cfg(windows)]
pub(crate) fn local_time() -> (i64, u32) {
    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn GetLocalTime(time: *mut [u16; 8]);
    }
    let mut t = [0; 8];
    // SAFETY: Windows fills eight numbers: year, month, day of the week, day, hour,
    // minute, second and millisecond.
    unsafe { GetLocalTime(&mut t) };
    let [year, month, _, day, hour, minute, second, _] = t.map(i32::from);
    day_and_second(year, month, day, [hour, minute, second])
}

#[cfg(not(windows))]
pub(crate) fn local_time() -> (i64, u32) {
    use std::ffi::{c_char, c_int, c_long};
    /// `struct tm` of Linux and macOS.
    #[repr(C)]
    struct Tm {
        /// second, minute, hour, day, month, year, and three we do not need
        parts: [c_int; 9],
        offset: c_long,
        zone: *const c_char,
    }
    unsafe extern "C" {
        fn time(out: *mut i64) -> i64;
        fn tzset();
        fn localtime_r(time: *const i64, out: *mut Tm) -> *mut Tm;
    }
    let mut t = Tm { parts: [0; 9], offset: 0, zone: std::ptr::null() };
    // SAFETY: `t` has the fields that the system fills, and both pointers are good.
    unsafe {
        tzset();
        let now = time(std::ptr::null_mut());
        localtime_r(&now, &mut t);
    }
    let [second, minute, hour, day, month, year, ..] = t.parts;
    day_and_second(year, month, day, [hour, minute, second])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_a_day() {
        let at = |h: u32, m: u32| h * 3600 + m * 60;
        let mut early = Daily::new(at(3, 0), (10, at(2, 58)));
        assert_eq!(early.wait((10, at(2, 58))), 60);
        assert_eq!(early.wait((10, at(2, 59) + 50)), 10);
        assert_eq!(early.wait((10, at(3, 0))), 0);
        assert_eq!(early.wait((10, at(3, 0))), 60);
        assert_eq!(early.wait((10, at(23, 59) + 59)), 1);
        // The clock went forward from 2 to 3, or the computer slept.
        assert_eq!(early.wait((11, at(5, 0))), 0);
        // And back.
        assert_eq!(early.wait((11, at(2, 0))), 60);
        assert_eq!(early.wait((11, at(3, 0))), 60);
        let mut late = Daily::new(at(3, 0), (10, at(3, 0)));
        assert_eq!(late.wait((10, at(3, 0))), 60);
        assert_eq!(late.wait((11, at(3, 1))), 0);
        let mut midnight = Daily::new(0, (10, 5));
        assert_eq!(midnight.wait((11, 0)), 0);
        // Summer time ends at midnight: the same day comes again.
        assert_eq!(midnight.wait((10, at(23, 0))), 60);
        assert_eq!(midnight.wait((11, 0)), 60);
    }

    #[test]
    fn what_was_missed_is_gone() {
        let start = Instant::now();
        let s = Duration::from_secs;
        let next = |now: u64| after(start, s(10), start + s(now)) - start;
        assert_eq!([next(0), next(9), next(10), next(35)], [s(10), s(10), s(20), s(40)]);
    }

    #[test]
    fn the_clock_of_this_computer() {
        let (day, second) = local_time();
        assert!(second < 24 * 60 * 60);
        // Every day has a higher number than the one before it.
        assert!(day_and_second(2026, 12, 31, [0; 3]).0 < day_and_second(2027, 1, 1, [0; 3]).0);
        assert!(day_and_second(2026, 2, 28, [0; 3]).0 < day_and_second(2026, 3, 1, [0; 3]).0);
        assert!(day > 0);
        // Time zones are at most 14 hours from the world clock, and whole quarters.
        let world = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64;
        let off = (i64::from(second) - world).rem_euclid(15 * 60);
        assert!(off <= 2 || off >= 15 * 60 - 2, "{off}");
    }
}
