//! `answer listen`: who is listening, and what is on its way to them.
//!
//! An announcement only puts the news in the mailbox of everyone who listens, so
//! it never waits for a slow connection. The connection empties that mailbox.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use blast::json::JsonValue;

/// How much news may wait for one listener. With more than this the connection
/// is closed: a page connects again by itself.
const MAX_WAITING: usize = 256;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Mailbox {
    news: VecDeque<String>,
    closed: bool,
    /// Tells the connection that there is something in an empty mailbox.
    wake: Option<Box<dyn Fn() + Send>>,
}

/// The way to one listener.
pub struct Line(Arc<Mutex<Mailbox>>);

impl Line {
    /// `send message`
    pub fn send<T: JsonValue>(&self, value: &T) {
        let mut mailbox = lock(&self.0);
        if mailbox.closed {
            return;
        }
        if mailbox.news.len() == MAX_WAITING {
            mailbox.closed = true;
            return;
        }
        mailbox.news.push_back(value.to_json_string());
        if mailbox.news.len() == 1
            && let Some(wake) = &mailbox.wake
        {
            wake();
        }
    }
}

/// Someone who listens. `who` has what they gave in the address.
pub struct Listener<T> {
    pub who: T,
    pub line: Line,
}

/// Everyone who listens to one `answer listen`.
pub struct Lines<T>(Arc<Mutex<Vec<Arc<Listener<T>>>>>);

impl<T> Default for Lines<T> {
    fn default() -> Self {
        Lines(Arc::default())
    }
}

impl<T> Clone for Lines<T> {
    fn clone(&self) -> Self {
        Lines(self.0.clone())
    }
}

impl<T: Send + Sync + 'static> Lines<T> {
    /// Someone starts to listen, until the [`Open`] is dropped.
    pub fn join(&self, who: T) -> (Arc<Listener<T>>, Open) {
        let mailbox = Arc::new(Mutex::new(Mailbox::default()));
        let line = Line(mailbox.clone());
        let me = Arc::new(Listener { who, line });
        lock(&self.0).push(me.clone());
        let (all, left) = (self.clone(), me.clone());
        let leave = Box::new(move || lock(&all.0).retain(|l| !Arc::ptr_eq(l, &left)));
        (me, Open { mailbox, leave })
    }

    /// Does something for everyone who listens now.
    pub fn each(&self, mut run: impl FnMut(&T, &Line)) {
        // A copy: `run` may announce something too, or someone may leave.
        let now = lock(&self.0).clone();
        for listener in now {
            run(&listener.who, &listener.line);
        }
    }

    #[cfg(test)]
    pub fn count(&self) -> usize {
        lock(&self.0).len()
    }
}

/// The other end of a [`Line`]: the news that the connection must write.
pub struct Open {
    mailbox: Arc<Mutex<Mailbox>>,
    leave: Box<dyn Fn() + Send>,
}

impl Open {
    /// Runs `wake` when news comes into an empty mailbox. It must not wait.
    pub(crate) fn when_news(&self, wake: Box<dyn Fn() + Send>) {
        lock(&self.mailbox).wake = Some(wake);
    }

    /// Empties the mailbox into `out`, as events. Gives true when nothing will
    /// come any more.
    pub(crate) fn write_news(&self, out: &mut Vec<u8>) -> bool {
        let mut mailbox = lock(&self.mailbox);
        for json in mailbox.news.drain(..) {
            out.extend_from_slice(b"data: ");
            out.extend_from_slice(json.as_bytes());
            out.extend_from_slice(b"\n\n");
        }
        mailbox.closed
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        lock(&self.mailbox).closed = true;
        (self.leave)();
    }
}
