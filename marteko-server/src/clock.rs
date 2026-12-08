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
    /// "every 5 minutes (clean.mko, line 3)"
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

pub(crate) fn repeat(time: Duration, run: impl Fn()) {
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

pub(crate) fn daily(second: u32, run: impl Fn()) {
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

/// A day and a minute, on the clock of this computer.
#[cfg(feature = "own")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Moment {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub minute: i64,
}

#[cfg(feature = "own")]
impl Moment {
    pub fn now() -> Moment {
        let (day, second) = local_time();
        // As in `day_and_second`. The first month and the first day are 1.
        let months = (day - 1).div_euclid(31);
        let (year, month) = ((months - 1).div_euclid(12), (months - 1).rem_euclid(12) + 1);
        Moment { year, month, day: (day - 1).rem_euclid(31) + 1, minute: i64::from(second / 60) }
    }

    /// `2026-12-08-0300`, for the name of a file.
    pub fn name(self) -> String {
        format!("{:04}-{:02}-{:02}-{:02}{:02}", self.year, self.month, self.day, self.minute / 60, self.minute % 60)
    }

    pub fn read(name: &str) -> Option<Moment> {
        let parts: Vec<&str> = name.split('-').collect();
        let number = |text: &str, long: usize| text.parse::<u32>().ok().filter(|_| text.len() == long).map(i64::from);
        let [year, month, day, time] = parts[..] else { return None };
        let time = number(time, 4)?;
        Some(Moment { year: number(year, 4)?, month: number(month, 2)?, day: number(day, 2)?, minute: time / 100 * 60 + time % 100 })
    }

    pub fn minutes(self) -> i64 {
        self.days() * 24 * 60 + self.minute
    }

    /// How many days after the first of March of the year 0.
    pub fn days(self) -> i64 {
        // A year that starts in March has its leap day at the end.
        let (year, month) = if self.month > 2 { (self.year, self.month - 3) } else { (self.year - 1, self.month + 9) };
        year * 365 + year / 4 - year / 100 + year / 400 + (month * 153 + 2) / 5 + self.day - 1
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
    // It counts months from 0, and years from 1900.
    day_and_second(year + 1900, month + 1, day, [hour, minute, second])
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

    #[cfg(feature = "own")]
    #[test]
    fn moments() {
        let read = |name| Moment::read(name).unwrap();
        let days = |from, to| read(to).days() - read(from).days();
        assert_eq!(read("2026-12-08-0305").name(), "2026-12-08-0305");
        assert_eq!(days("2026-12-31-0300", "2027-01-01-0000"), 1);
        assert_eq!([days("2028-02-28-0000", "2028-03-01-0000"), days("2027-02-28-0000", "2027-03-01-0000")], [2, 1]);
        assert_eq!(days("2000-01-01-0000", "2026-12-08-0000"), 9838);
        assert!(["", "x", "2026-12-08", "2026-12-8-0300", "2026-12-08-0300-2"].iter().all(|n| Moment::read(n).is_none()));
        for (month, day) in [(1, 1), (1, 31), (12, 1), (12, 31)] {
            let number = day_and_second(2026, month, day, [0; 3]).0;
            let months = (number - 1).div_euclid(31);
            assert_eq!(((months - 1).div_euclid(12), (months - 1).rem_euclid(12) + 1, (number - 1).rem_euclid(31) + 1), (2026, month.into(), day.into()));
        }
        // At most a day from what it is in London.
        let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let today = seconds / (24 * 60 * 60) + read("1970-01-01-0000").days();
        assert!((Moment::now().days() - today).abs() <= 1, "{:?}", Moment::now());
        assert_eq!(read(&Moment::now().name()).days(), Moment::now().days());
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
