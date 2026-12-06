//! `answer listen`: who is listening, and what is on its way to them.
//!
//! An announcement only puts the news in the queue of everyone who listens, so
//! it never waits for a slow connection. `http.rs` empties those queues.

use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use blast::json::JsonValue;

/// How much news may wait for one listener. With more than this the connection
/// is closed: a page connects again by itself.
const MAX_WAITING: usize = 256;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The way to one listener.
pub struct Line(Mutex<Option<SyncSender<String>>>);

impl Line {
    /// `send message`
    pub fn send<T: JsonValue>(&self, value: &T) {
        let mut queue = lock(&self.0);
        if let Some(open) = &*queue
            && open.try_send(value.to_json_string()).is_err()
        {
            *queue = None;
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
        let (sender, news) = sync_channel(MAX_WAITING);
        let line = Line(Mutex::new(Some(sender)));
        let me = Arc::new(Listener { who, line });
        lock(&self.0).push(me.clone());
        let (all, left) = (self.clone(), me.clone());
        let leave = move || lock(&all.0).retain(|l| !Arc::ptr_eq(l, &left));
        (me, Open { news, leave: Box::new(leave) })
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
    pub news: Receiver<String>,
    leave: Box<dyn Fn() + Send>,
}

impl Drop for Open {
    fn drop(&mut self) {
        (self.leave)();
    }
}
