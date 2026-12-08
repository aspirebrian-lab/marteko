//! The connections to a database far away. There is a limited number of them, and an answer
//! that needs one waits until someone gives one back. On Windows, its thread does something
//! else meanwhile.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::wire::lock;

#[cfg(windows)]
pub(crate) use crate::fibers::Bell;

/// Here every connection has its own thread, so it can wait.
#[cfg(not(windows))]
#[derive(Default)]
pub(crate) struct Bell {
    rang: Mutex<bool>,
    ring: std::sync::Condvar,
}

#[cfg(not(windows))]
impl Bell {
    pub fn new() -> Bell {
        Bell::default()
    }

    pub fn ring(&self) {
        *lock(&self.rang) = true;
        self.ring.notify_one();
    }

    pub fn wait(&self) {
        let mut rang = lock(&self.rang);
        while !*rang {
            rang = self.ring.wait(rang).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

/// What someone gets: a connection, or the right to open one.
pub(crate) enum Got<C> {
    Open(C, Instant),
    New,
}

struct Waiter<C> {
    bell: Bell,
    got: Mutex<Option<Got<C>>>,
}

pub(crate) struct Pool<C> {
    state: Mutex<State<C>>,
}

struct State<C> {
    /// Nobody uses these now. With when they were used.
    free: Vec<(C, Instant)>,
    /// How many more can be opened.
    left: usize,
    waiting: VecDeque<Arc<Waiter<C>>>,
}

impl<C> Pool<C> {
    pub fn new(most: usize) -> Pool<C> {
        Pool { state: Mutex::new(State { free: Vec::new(), left: most, waiting: VecDeque::new() }) }
    }

    /// Waits for a connection. Whoever calls this must give it back, or say that it is gone.
    pub fn take(&self) -> Got<C> {
        let waiter = {
            let mut state = lock(&self.state);
            // The one that was used last: the others can close when it is less busy.
            if let Some((connection, used)) = state.free.pop() {
                return Got::Open(connection, used);
            }
            if state.left > 0 {
                state.left -= 1;
                return Got::New;
            }
            let waiter = Arc::new(Waiter { bell: Bell::new(), got: Mutex::new(None) });
            state.waiting.push_back(waiter.clone());
            waiter
        };
        // Waiting can end in a panic, when someone else in `at the same time` failed. By
        // then there is a connection, and it must go to the next one.
        let mine = Mine(self, &waiter);
        waiter.bell.wait();
        let got = lock(&waiter.got).take();
        std::mem::forget(mine);
        got.expect("the bell rings after that")
    }

    pub fn give_back(&self, connection: C) {
        self.give(Got::Open(connection, Instant::now()));
    }

    /// A connection is closed, or did not open.
    pub fn gone(&self) {
        self.give(Got::New);
    }

    fn give(&self, got: Got<C>) {
        let mut state = lock(&self.state);
        if let Some(next) = state.waiting.pop_front() {
            drop(state);
            *lock(&next.got) = Some(got);
            next.bell.ring();
            return;
        }
        match got {
            Got::Open(connection, used) => state.free.push((connection, used)),
            Got::New => state.left += 1,
        }
    }
}

struct Mine<'a, C>(&'a Pool<C>, &'a Waiter<C>);

impl<C> Drop for Mine<'_, C> {
    fn drop(&mut self) {
        if let Some(got) = lock(&self.1.got).take() {
            self.0.give(got);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn never_more_than_allowed() {
        let pool = Pool::new(3);
        let (busy, opened, gone) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));

        std::thread::scope(|s| {
            for i in 0..20 {
                let (pool, busy, opened, gone) = (&pool, &busy, &opened, &gone);
                s.spawn(move || {
                    for turn in 0..50 {
                        let connection = match pool.take() {
                            Got::Open(c, _) => c,
                            Got::New => opened.fetch_add(1, Ordering::SeqCst),
                        };
                        assert!(busy.fetch_add(1, Ordering::SeqCst) < 3);
                        std::thread::sleep(Duration::from_micros(50));
                        busy.fetch_sub(1, Ordering::SeqCst);
                        if i == 0 && turn % 10 == 0 {
                            gone.fetch_add(1, Ordering::SeqCst);
                            pool.gone();
                        } else {
                            pool.give_back(connection);
                        }
                    }
                });
            }
        });

        let state = lock(&pool.state);
        assert_eq!((state.free.len() + state.left, state.waiting.len()), (3, 0));
        assert!(opened.into_inner() <= 3 + gone.into_inner());
    }
}
