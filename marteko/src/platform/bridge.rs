//! Callbacks waiting for the outside world: network replies, live event
//! streams and timers.
//!
//! Each callback is stored under a number and tied to the owner that
//! registered it. If that owner is gone by the time the reply arrives (the
//! user navigated away), the reply is ignored instead of touching freed state.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use crate::dom::with_flush;
use crate::reactive::{Owner, on_cleanup};

type Once = Box<dyn FnOnce(u16, String)>;
type Many = Rc<dyn Fn(String)>;
type Timer = Box<dyn FnOnce()>;

struct Waiting<F> {
    owner: Option<Owner>,
    callback: F,
}

thread_local! {
    static NEXT_ID: Cell<u32> = const { Cell::new(1) };
    static FETCHES: RefCell<HashMap<u32, Waiting<Once>>> = RefCell::new(HashMap::new());
    static STREAMS: RefCell<HashMap<u32, Waiting<Many>>> = RefCell::new(HashMap::new());
    static TIMERS: RefCell<HashMap<u32, Waiting<Timer>>> = RefCell::new(HashMap::new());
}

fn next_id() -> u32 {
    NEXT_ID.with(|n| {
        let id = n.get();
        n.set(id + 1);
        id
    })
}

fn run_in(owner: Option<Owner>, f: impl FnOnce()) {
    match owner {
        Some(owner) if owner.is_alive() => with_flush(|| owner.run(f)),
        Some(_) => {} // The owner is gone: ignore the reply.
        None => with_flush(f),
    }
}

pub(crate) fn register_fetch(callback: impl FnOnce(u16, String) + 'static) -> u32 {
    let id = next_id();
    let owner = Owner::current();
    FETCHES.with(|f| {
        f.borrow_mut().insert(
            id,
            Waiting {
                owner,
                callback: Box::new(callback),
            },
        )
    });
    id
}

pub(crate) fn fetch_done(id: u32, status: u16, body: String) {
    let waiting = FETCHES.with(|f| f.borrow_mut().remove(&id));
    if let Some(w) = waiting {
        let callback = w.callback;
        run_in(w.owner, move || callback(status, body));
    }
}

pub(crate) fn register_stream(callback: impl Fn(String) + 'static) -> u32 {
    let id = next_id();
    let owner = Owner::current();
    STREAMS.with(|s| {
        s.borrow_mut().insert(
            id,
            Waiting {
                owner,
                callback: Rc::new(callback),
            },
        )
    });
    on_cleanup(move || {
        STREAMS.with(|s| s.borrow_mut().remove(&id));
        super::sse_close(id);
    });
    id
}

pub(crate) fn stream_message(id: u32, data: String) {
    let found = STREAMS.with(|s| {
        s.borrow()
            .get(&id)
            .map(|w| (w.owner, Rc::clone(&w.callback)))
    });
    if let Some((owner, callback)) = found {
        run_in(owner, move || callback(data));
    }
}

pub(crate) fn register_timer(callback: impl FnOnce() + 'static) -> u32 {
    let id = next_id();
    let owner = Owner::current();
    TIMERS.with(|t| {
        t.borrow_mut().insert(
            id,
            Waiting {
                owner,
                callback: Box::new(callback),
            },
        )
    });
    on_cleanup(move || {
        let removed = TIMERS.with(|t| t.borrow_mut().remove(&id));
        if removed.is_some() {
            super::clear_timeout(id);
        }
    });
    id
}

pub(crate) fn timer_fired(id: u32) {
    let waiting = TIMERS.with(|t| t.borrow_mut().remove(&id));
    if let Some(w) = waiting {
        run_in(w.owner, w.callback);
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn pending_timer_ids() -> Vec<u32> {
    let mut ids: Vec<u32> = TIMERS.with(|t| t.borrow().keys().copied().collect());
    ids.sort();
    ids
}
