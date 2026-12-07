//! `at the same time`: every line of such a block runs while the others wait.
//!
//! On Windows they are fibers of the same thread, when an answer does this. Elsewhere,
//! and in an `every` block, each has its own thread. When one of them fails, the
//! others stop at the next moment that they wait for something, or try to.

use std::any::Any;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::{login, trace};

/// Does one line. Gives false when the others must stop.
pub type Work<'a> = &'a mut (dyn FnMut() -> bool + Send);

/// The lines of one block.
pub(crate) struct Group {
    stopped: AtomicBool,
    /// The first one that did not work. `usize::MAX`: none.
    failed: AtomicUsize,
    /// The block around this one. That one waits for us, so it is still there.
    around: *const Group,
    panic: Mutex<Option<Box<dyn Any + Send>>>,
    /// `log in` of one of them is for the whole answer.
    login: Mutex<Option<login::Wish>>,
}

// SAFETY: `around` is only read, and is there as long as this is.
unsafe impl Sync for Group {}

thread_local! {
    /// The block that this thread or fiber works for.
    static GROUP: Cell<*const Group> = const { Cell::new(null()) };
}

/// What belongs to what a thread works on: an answer, or one line of it.
pub(crate) struct Context {
    #[cfg(any(windows, feature = "database"))]
    unit: Option<crate::database::Now>,
    news: Option<crate::live::Held>,
    login: Option<login::Wish>,
    place: Option<trace::Place>,
    group: *const Group,
}

impl Context {
    /// This thread goes on with something else, until `put`.
    pub(crate) fn take() -> Context {
        Context {
            #[cfg(any(windows, feature = "database"))]
            unit: crate::database::swap(None),
            news: crate::live::swap(None),
            login: login::swap(None),
            place: trace::swap(None),
            group: GROUP.replace(null()),
        }
    }

    pub(crate) fn put(self) {
        #[cfg(any(windows, feature = "database"))]
        crate::database::swap(self.unit);
        crate::live::swap(self.news);
        login::swap(self.login);
        trace::swap(self.place);
        GROUP.set(self.group);
    }
}

/// Says that this line does not have to go on. Not an error: nobody sees it.
struct Stopped;

impl Group {
    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        #[cfg(windows)]
        crate::fibers::stop_some();
    }
}

/// Is this one stopped, or one around it?
pub(crate) fn is_stopped(mut group: *const Group) -> bool {
    // SAFETY: a group is there as long as one of its lines is busy, and the ones
    // around it are there even longer.
    while let Some(now) = unsafe { group.as_ref() } {
        if now.stopped.load(Ordering::Relaxed) {
            return true;
        }
        group = now.around;
    }
    false
}

/// Whoever waits for something calls this before and after it. When another line
/// failed, this one ends here: it undoes what it was doing, and no code after it runs.
pub(crate) fn go_on() {
    if is_stopped(GROUP.get()) && !std::thread::panicking() {
        resume_unwind(Box::new(Stopped));
    }
}

/// The block that this is a part of, or null.
#[cfg(any(windows, feature = "client"))]
pub(crate) fn current() -> *const Group {
    GROUP.get()
}

/// Runs all of them, each while the others wait. Gives which one failed first, when
/// one did. In that case, not all of them have to be done.
pub fn together(all: &mut [Work]) -> Option<usize> {
    // Each has its own use of the database, so ours has to be done.
    crate::before_call();
    run(all, |count, one| {
        #[cfg(windows)]
        if crate::fibers::run_all(count, one) {
            return;
        }
        std::thread::scope(|s| {
            for i in 1..count {
                if std::thread::Builder::new().spawn_scoped(s, move || one(i)).is_err() {
                    one(i);
                }
            }
            one(0);
        });
    })
}

/// The same, one after the other: in a test, the order is always the same.
pub fn one_by_one(all: &mut [Work]) -> Option<usize> {
    crate::before_call();
    run(all, |count, one| (0..count).for_each(one))
}

fn run(all: &mut [Work], start: impl FnOnce(usize, &(dyn Fn(usize) + Sync))) -> Option<usize> {
    let group = Group {
        stopped: AtomicBool::new(false),
        failed: AtomicUsize::new(usize::MAX),
        around: GROUP.get(),
        panic: Mutex::new(None),
        login: Mutex::new(None),
    };
    let place = trace::now();
    let all: Vec<Mutex<&mut Work>> = all.iter_mut().map(Mutex::new).collect();
    start(all.len(), &|i| {
        // Each line stores on its own, whoever runs it.
        let before = Context::take();
        GROUP.set(&group);
        trace::swap(place);
        let worked = catch_unwind(AssertUnwindSafe(|| {
            go_on();
            all[i].lock().unwrap_or_else(PoisonError::into_inner)()
        }));
        let wish = login::swap(None);
        before.put();
        if let Some(wish) = wish {
            *group.login.lock().unwrap_or_else(PoisonError::into_inner) = Some(wish);
        }
        match worked {
            Ok(true) => {}
            Ok(false) => {
                let _ = group.failed.compare_exchange(usize::MAX, i, Ordering::Relaxed, Ordering::Relaxed);
                group.stop();
            }
            Err(stopped) if stopped.is::<Stopped>() => {}
            Err(panic) => {
                *group.panic.lock().unwrap_or_else(PoisonError::into_inner) = Some(panic);
                group.stop();
            }
        }
    });
    if let Some(panic) = group.panic.into_inner().unwrap_or_else(PoisonError::into_inner) {
        resume_unwind(panic);
    }
    go_on();
    if let Some(wish) = group.login.into_inner().unwrap_or_else(PoisonError::into_inner) {
        login::swap(Some(wish));
    }
    Some(group.failed.into_inner()).filter(|i| *i != usize::MAX)
}

#[cfg(test)]
#[path = "together_tests.rs"]
mod tests;
