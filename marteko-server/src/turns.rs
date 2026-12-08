//! Turns for the units of this server, for a database that has no locks to wait for: MongoDB
//! refuses the second one at once. Most units go together. One that was refused before, or
//! that cannot start again, goes alone.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::bell::Bell;
use crate::wire::lock;

#[derive(Default)]
pub(crate) struct Turns(Mutex<State>);

#[derive(Default)]
struct State {
    together: usize,
    alone: bool,
    /// In the order in which they came, so nobody waits forever.
    waiting: VecDeque<Arc<Waiter>>,
}

struct Waiter {
    alone: bool,
    bell: Bell,
    /// It has its turn.
    turn: Mutex<bool>,
}

/// Someone has a turn for as long as this lives.
pub(crate) struct Turn {
    turns: Arc<Turns>,
    pub alone: bool,
}

impl State {
    /// Gives the turn, when that is possible now.
    fn fits(&mut self, alone: bool) -> bool {
        if self.alone || (alone && self.together > 0) {
            return false;
        }
        if alone {
            self.alone = true;
        } else {
            self.together += 1;
        }
        true
    }
}

impl Turns {
    /// Waits for a turn. On Windows, the thread does something else meanwhile.
    pub fn take(self: &Arc<Turns>, alone: bool) -> Turn {
        let turn = || Turn { turns: self.clone(), alone };
        let waiter = {
            let mut state = lock(&self.0);
            if state.waiting.is_empty() && state.fits(alone) {
                return turn();
            }
            let waiter = Arc::new(Waiter { alone, bell: Bell::new(), turn: Mutex::new(false) });
            state.waiting.push_back(waiter.clone());
            waiter
        };
        /// Waiting can end in a panic, when someone else in `at the same time` failed.
        struct Mine<'a>(&'a Arc<Turns>, &'a Waiter);
        impl Drop for Mine<'_> {
            fn drop(&mut self) {
                if std::mem::take(&mut *lock(&self.1.turn)) {
                    self.0.give_back(self.1.alone);
                }
            }
        }
        let mine = Mine(self, &waiter);
        waiter.bell.wait();
        *lock(&waiter.turn) = false;
        drop(mine);
        turn()
    }

    fn give_back(&self, alone: bool) {
        let mut next = Vec::new();
        let mut state = lock(&self.0);
        if alone {
            state.alone = false;
        } else {
            state.together -= 1;
        }
        while let Some(first) = state.waiting.front().cloned()
            && state.fits(first.alone)
        {
            state.waiting.pop_front();
            next.push(first);
        }
        drop(state);
        for waiter in next {
            *lock(&waiter.turn) = true;
            waiter.bell.ring();
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.turns.give_back(self.alone);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::time::Duration;

    #[test]
    fn together_or_alone() {
        let turns: Arc<Turns> = Arc::default();
        let (inside, most) = (AtomicUsize::new(0), AtomicUsize::new(0));

        std::thread::scope(|s| {
            for i in 0..12 {
                let (turns, inside, most) = (&turns, &inside, &most);
                s.spawn(move || {
                    for n in 0..40 {
                        let turn = turns.take((i + n) % 4 == 0);
                        let others = inside.fetch_add(1, SeqCst);
                        most.fetch_max(others + 1, SeqCst);
                        std::thread::sleep(Duration::from_micros(100));
                        assert!(!turn.alone || (others == 0 && inside.load(SeqCst) == 1));
                        inside.fetch_sub(1, SeqCst);
                    }
                });
            }
        });

        let state = lock(&turns.0);
        assert!(!state.alone && state.together == 0 && state.waiting.is_empty());
        assert!(most.into_inner() > 1);
    }
}
