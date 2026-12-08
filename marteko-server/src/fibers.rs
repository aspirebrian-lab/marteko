//! Waiting without keeping a thread busy, on Windows.
//!
//! An answer that asks another server waits most of the time. A thread for each of
//! those is a lot of work for Windows. So a thread has fibers: each one has its own
//! stack, and the thread goes from one to the other by itself. When a fiber has to
//! wait, the thread goes on with another one. Nobody who writes an answer sees this.
//!
//! What keeps it right:
//! - A fiber always stays on its thread. So everything that belongs to a thread still
//!   does, and the locks that an answer has are unlocked where they were locked.
//!   What belongs to one answer is a [`Context`], and moves along.
//! - Windows tells the thread that started something when it is done: it calls
//!   `done`, only while that thread looks for news ([`look`], [`nap`], and the
//!   queue in `shared.rs`). So nothing here happens at the same time.
//! - An [`Op`] is on the stack of the fiber that waits for it. That one only goes on
//!   when Windows is done with it.
//! - Whoever waits has no lock that others on this thread want. The compiler and
//!   `before_call` see to that.

use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::{BTreeSet, VecDeque};
use std::ffi::c_void;
use std::io;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use crate::shared::{FOREVER, Overlapped};
use crate::together::{self, Context, Group};

#[cfg(feature = "net")]
#[path = "fibers_calls.rs"]
mod calls;
#[cfg(feature = "bell")]
pub(crate) use calls::Bell;
#[cfg(feature = "net")]
pub(crate) use calls::{elsewhere, read, write};

/// How many there can be in all. Above that, a thread really waits.
const MAX_FIBERS: usize = 16 * 1024;
/// How many a thread keeps for later.
const KEEP: usize = 32;
/// How large a stack can become. It starts small.
const STACK: usize = 2 * 1024 * 1024;

type Fiber = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ConvertThreadToFiber(given: *mut c_void) -> Fiber;
    fn CreateFiberEx(commit: usize, reserve: usize, flags: u32, start: unsafe extern "system" fn(*mut c_void), given: *mut c_void) -> Fiber;
    fn SwitchToFiber(fiber: Fiber);
    fn DeleteFiber(fiber: Fiber);
    fn SleepEx(milliseconds: u32, alertable: i32) -> u32;
    fn WaitForSingleObjectEx(handle: *mut c_void, milliseconds: u32, alertable: i32) -> u32;
    fn GetCurrentProcess() -> *mut c_void;
    fn CancelIoEx(file: *mut c_void, what: *mut Overlapped) -> i32;
}

const STOPPED: i32 = 995;

static FIBERS: AtomicUsize = AtomicUsize::new(0);

/// What a thread knows about its fibers.
struct Here {
    /// What every fiber does when it has nothing to go on with. `None`: this thread
    /// has no fibers, and really waits.
    work: RefCell<Option<Rc<dyn Fn()>>>,
    first: Cell<Fiber>,
    now: Cell<Fiber>,
    /// These can go on.
    ready: RefCell<VecDeque<Fiber>>,
    /// These looked for work when another one could go on.
    free: RefCell<Vec<Fiber>>,
    /// How many wait for Windows.
    waiting: Cell<usize>,
    /// Lines of `at the same time` that nobody started yet.
    lines: RefCell<VecDeque<(*const Lines, usize)>>,
    /// Who waits at most until when.
    late: RefCell<BTreeSet<(Instant, *const Op)>>,
}

thread_local! {
    static HERE: Here = const {
        Here {
            work: RefCell::new(None),
            first: Cell::new(null_mut()),
            now: Cell::new(null_mut()),
            ready: RefCell::new(VecDeque::new()),
            free: RefCell::new(Vec::new()),
            waiting: Cell::new(0),
            lines: RefCell::new(VecDeque::new()),
            late: RefCell::new(BTreeSet::new()),
        }
    };
}

/// Something that a fiber waits for.
#[repr(C)]
struct Op {
    /// The first field: Windows gives its address back.
    overlapped: UnsafeCell<Overlapped>,
    /// An error or 0, and how many bytes.
    result: Cell<Option<(i32, usize)>>,
    /// Who waits. Null: the thread itself.
    fiber: Cell<Fiber>,
    /// What Windows reads or writes: null when it is something else.
    file: *mut c_void,
    too_late: Cell<bool>,
    /// Who can stop it.
    group: *const Group,
}

impl Op {
    fn new(file: *mut c_void) -> Op {
        Op {
            overlapped: UnsafeCell::new(Overlapped::new()),
            result: Cell::new(None),
            fiber: Cell::new(null_mut()),
            file,
            too_late: Cell::new(false),
            group: together::current(),
        }
    }

    fn finish(&self, error: i32, bytes: usize) {
        self.result.set(Some((error, bytes)));
        let fiber = self.fiber.get();
        if !fiber.is_null() {
            HERE.with(|here| here.ready.borrow_mut().push_back(fiber));
        }
    }

    #[cfg(any(feature = "net", test))]
    fn wait(&self, until: Option<Instant>) -> io::Result<usize> {
        self.wait_with(next_fiber(), until)
    }

    /// Goes on when `finish` was called. Meanwhile the thread does something else.
    fn wait_with(&self, next: Option<Fiber>, until: Option<Instant>) -> io::Result<usize> {
        let late = until.map(|until| (until, std::ptr::from_ref(self)));
        HERE.with(|here| {
            here.waiting.update(|n| n + 1);
            if let Some(late) = late {
                here.late.borrow_mut().insert(late);
            }
        });
        if let Some(next) = next {
            let context = Context::take();
            self.fiber.set(HERE.with(|here| here.now.get()));
            switch(next);
            context.put();
        }
        let mut stopped = false;
        while self.result.get().is_none() {
            nap(if self.group.is_null() { FOREVER } else { 50 });
            // Another thread can say so.
            if !stopped && until.is_some() && together::is_stopped(self.group) {
                stopped = true;
                self.stop();
            }
        }
        HERE.with(|here| {
            here.waiting.update(|n| n - 1);
            if let Some(late) = late {
                here.late.borrow_mut().remove(&late);
            }
        });
        // From here on, Windows does not need anything of it any more.
        together::go_on();
        match self.result.get() {
            Some((0, bytes)) => Ok(bytes),
            Some((STOPPED, _)) if self.too_late.get() => Err(io::ErrorKind::TimedOut.into()),
            Some((error, _)) => Err(io::Error::from_raw_os_error(error)),
            None => unreachable!("we waited for it"),
        }
    }

    /// It does not have to go on.
    fn stop(&self) {
        if self.result.get().is_some() {
            return;
        }
        if self.file.is_null() {
            return self.finish(STOPPED, 0);
        }
        // Windows still says when it is done. When it was done already, this does
        // nothing.
        // SAFETY: the one who waits has the file open.
        unsafe { CancelIoEx(self.file, self.overlapped.get()) };
    }
}

fn switch(next: Fiber) {
    HERE.with(|here| here.now.set(next));
    // SAFETY: `next` is a fiber of this thread that does not run now.
    unsafe { SwitchToFiber(next) };
}

unsafe extern "system" fn begin(_: *mut c_void) {
    let work = HERE.with(|here| here.work.borrow().clone());
    work.expect("a thread with fibers has work")();
}

/// One that can take the place of the fiber that asks this.
fn next_fiber() -> Option<Fiber> {
    HERE.with(|here| {
        here.work.borrow().as_ref()?;
        let there = here.ready.borrow_mut().pop_front().or_else(|| here.free.borrow_mut().pop());
        if there.is_some() {
            return there;
        }
        if FIBERS.fetch_add(1, Ordering::Relaxed) < MAX_FIBERS {
            // SAFETY: `begin` never ends.
            let new = unsafe { CreateFiberEx(0, STACK, 0, begin, null_mut()) };
            if !new.is_null() {
                return Some(new);
            }
        }
        FIBERS.fetch_sub(1, Ordering::Relaxed);
        None
    })
}

/// Gives this thread fibers. Each of them does `work`, which never ends and calls
/// [`go_on`] all the time.
pub(crate) fn start(work: impl Fn() + 'static) {
    let work: Rc<dyn Fn()> = Rc::new(work);
    // SAFETY: a new thread has no fibers yet.
    let me = unsafe { ConvertThreadToFiber(null_mut()) };
    if !me.is_null() {
        HERE.with(|here| {
            here.first.set(me);
            here.now.set(me);
            here.work.replace(Some(work.clone()));
        });
    }
    work();
}

/// Lets everyone go on who can. `look`: ask Windows first whether something is done.
pub(crate) fn go_on(ask: bool) {
    HERE.with(|here| {
        if here.waiting.get() == 0 {
            return;
        }
        if ask {
            look();
        }
        stop_late(here);
    });
    loop {
        if let Some(line) = HERE.with(|here| here.lines.borrow_mut().pop_front()) {
            run_line(line);
            continue;
        }
        let Some(next) = HERE.with(|here| here.ready.borrow_mut().pop_front()) else {
            break;
        };
        HERE.with(|here| here.free.borrow_mut().push(here.now.get()));
        switch(next);
    }
    HERE.with(|here| {
        let mut free = here.free.borrow_mut();
        while free.len() > KEEP {
            let at = usize::from(free[0] == here.first.get());
            // SAFETY: it looks for work, so nothing on its stack needs to be dropped,
            // and nobody knows about it any more.
            unsafe { DeleteFiber(free.swap_remove(at)) };
            FIBERS.fetch_sub(1, Ordering::Relaxed);
        }
    });
}

/// How long this thread can sleep, in milliseconds.
pub(crate) fn patience() -> u32 {
    HERE.with(|here| {
        let late = here.late.borrow();
        late.first().map_or(FOREVER, |(until, _)| {
            let left = until.saturating_duration_since(Instant::now());
            // Rounded up, or it would look too early a few times.
            u32::try_from(left.as_micros().div_ceil(1000)).unwrap_or(FOREVER - 1)
        })
    })
}

/// Hears from Windows what is done, without waiting.
fn look() {
    // SAFETY: this program is there as long as we are, so it never waits.
    unsafe { WaitForSingleObjectEx(GetCurrentProcess(), 0, 1) };
}

/// Waits until something is done or late, or for this many milliseconds.
fn nap(most: u32) {
    // SAFETY: only waits.
    unsafe { SleepEx(patience().min(most), 1) };
    HERE.with(stop_late);
}

/// Stops everything that takes too long.
fn stop_late(here: &Here) {
    if here.late.borrow().is_empty() {
        return;
    }
    let now = Instant::now();
    loop {
        let mut late = here.late.borrow_mut();
        if late.first().is_none_or(|(until, _)| *until > now) {
            return;
        }
        let (_, op) = late.pop_first().expect("there is one");
        drop(late);
        // SAFETY: whoever owns it still waits: it leaves this list first.
        let op = unsafe { &*op };
        op.too_late.set(true);
        op.stop();
    }
}

/// Stops whoever waits here for a block that stopped.
pub(crate) fn stop_some() {
    let waiting: Vec<*const Op> = HERE.with(|here| here.late.borrow().iter().map(|(_, op)| *op).collect());
    for op in waiting {
        // SAFETY: whoever owns it still waits: it leaves the list first.
        let op = unsafe { &*op };
        if together::is_stopped(op.group) {
            op.stop();
        }
    }
}

/// The lines of one `at the same time`.
struct Lines {
    run: *const (dyn Fn(usize) + Sync),
    left: Cell<usize>,
    done: Op,
}

/// Runs `one` with every number below `count`, each on its own fiber. Gives false when
/// this thread has none.
pub(crate) fn run_all(count: usize, one: &(dyn Fn(usize) + Sync)) -> bool {
    if count == 0 {
        return true;
    }
    let Some(next) = next_fiber() else {
        return false;
    };
    // SAFETY: only how long it lives is another one: we stay here until all of them
    // are done.
    let run = unsafe { std::mem::transmute::<&(dyn Fn(usize) + Sync), &'static (dyn Fn(usize) + Sync)>(one) };
    let lines = Lines { run, left: Cell::new(count), done: Op::new(null_mut()) };
    HERE.with(|here| here.lines.borrow_mut().extend((0..count).map(|i| (&raw const lines, i))));
    // When a block around this one stops, `go_on` in here ends us. By then all of
    // them are done.
    let _ = lines.done.wait_with(Some(next), None);
    true
}

fn run_line((lines, i): (*const Lines, usize)) {
    // SAFETY: `run_all` waits for all of them. The last one lets it go on, and does not
    // use `lines` after that.
    let lines = unsafe { &*lines };
    unsafe { (*lines.run)(i) };
    lines.left.update(|n| n - 1);
    if lines.left.get() == 0 {
        lines.done.finish(0, 0);
    }
}

#[cfg(any(feature = "outside", feature = "mongodb", feature = "own-far", test))]
pub(crate) fn sleep(time: std::time::Duration) {
    together::go_on();
    // It always ends by being late.
    let _ = Op::new(null_mut()).wait(Some(Instant::now() + time));
}
