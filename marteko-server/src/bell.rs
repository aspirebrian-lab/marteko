//! Waits until someone else is done. On Windows, the thread does something else meanwhile.

#[cfg(not(windows))]
use std::sync::Mutex;

#[cfg(not(windows))]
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
