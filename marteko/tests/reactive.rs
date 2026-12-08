//! Tests for the reactive core. Run with `cargo test -p marteko`.
//!
//! Every test runs in its own thread and therefore gets its own empty runtime.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use marteko::prelude::*;

fn counter() -> Rc<Cell<usize>> {
    Rc::new(Cell::new(0))
}

#[test]
fn signal_read_and_write() {
    let count = signal(1);
    assert_eq!(count.get(), 1);
    count.set(2);
    assert_eq!(count.get(), 2);
    count.update(|n| *n += 10);
    assert_eq!(count.get(), 12);
}

#[test]
fn signals_are_copy() {
    let count = signal(0);
    let increment = move || count.update(|n| *n += 1);
    let read = move || count.get();
    increment();
    increment();
    assert_eq!(read(), 2);
}

#[test]
fn effect_runs_now_and_on_every_change() {
    let count = signal(0);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s = seen.clone();
    effect(move || s.borrow_mut().push(count.get()));
    count.set(5);
    count.set(7);
    assert_eq!(*seen.borrow(), vec![0, 5, 7]);
}

#[test]
fn effect_ignores_signals_it_does_not_read() {
    let read = signal(0);
    let unread = signal(0);
    let runs = counter();
    let r = runs.clone();
    effect(move || {
        read.get();
        r.set(r.get() + 1);
    });
    unread.set(1);
    assert_eq!(runs.get(), 1);
}

#[test]
fn memo_only_notifies_on_real_change() {
    let number = signal(2);
    let is_even = memo(move || number.get() % 2 == 0);
    let runs = counter();
    let r = runs.clone();
    effect(move || {
        is_even.get();
        r.set(r.get() + 1);
    });
    number.set(4);
    number.set(6);
    assert_eq!(runs.get(), 1);
    number.set(7);
    assert_eq!(runs.get(), 2);
}

#[test]
fn diamond_has_no_stale_values() {
    let a = signal(1);
    let double = memo(move || a.get() * 2);
    let pairs = Rc::new(RefCell::new(Vec::new()));
    let p = pairs.clone();
    effect(move || p.borrow_mut().push((a.get(), double.get())));
    a.set(2);
    a.set(3);
    assert_eq!(*pairs.borrow(), vec![(1, 2), (2, 4), (3, 6)]);
}

#[test]
fn batch_runs_effects_once() {
    let first = signal("Ada");
    let last = signal("Lovelace");
    let names = Rc::new(RefCell::new(Vec::new()));
    let n = names.clone();
    effect(move || {
        n.borrow_mut()
            .push(format!("{} {}", first.get(), last.get()))
    });
    batch(|| {
        first.set("Grace");
        last.set("Hopper");
    });
    assert_eq!(*names.borrow(), vec!["Ada Lovelace", "Grace Hopper"]);
}

#[test]
fn dependencies_follow_branches() {
    let show_details = signal(false);
    let details = signal("v1");
    let runs = counter();
    let r = runs.clone();
    effect(move || {
        r.set(r.get() + 1);
        if show_details.get() {
            details.get();
        }
    });
    details.set("v2");
    assert_eq!(runs.get(), 1);
    show_details.set(true);
    details.set("v3");
    assert_eq!(runs.get(), 3);
    show_details.set(false);
    details.set("v4");
    assert_eq!(runs.get(), 4);
}

#[test]
fn untrack_prevents_dependency() {
    let count = signal(0);
    let step = signal(1);
    let runs = counter();
    let r = runs.clone();
    effect(move || {
        count.get();
        untrack(|| step.get());
        r.set(r.get() + 1);
    });
    step.set(5);
    assert_eq!(runs.get(), 1);
}

#[test]
fn disposing_an_owner_frees_everything() {
    let outside = signal(0);
    let runs = counter();
    let cleaned = counter();
    let r = runs.clone();
    let c = cleaned.clone();
    let (inner, owner) = root(move || {
        let inner = signal(1);
        effect(move || {
            outside.get();
            r.set(r.get() + 1);
        });
        on_cleanup(move || c.set(c.get() + 1));
        inner
    });
    outside.set(1);
    assert_eq!(runs.get(), 2);

    owner.dispose();
    assert_eq!(cleaned.get(), 1);
    assert!(!inner.is_alive());
    outside.set(2);
    assert_eq!(runs.get(), 2, "the effect is gone");
    assert_eq!(marteko::live_effect_count(), 0);
}

#[test]
fn effects_clean_up_before_rerunning() {
    let trigger = signal(0);
    let cleanups = counter();
    let c = cleanups.clone();
    effect(move || {
        trigger.get();
        let c = c.clone();
        on_cleanup(move || c.set(c.get() + 1));
    });
    trigger.set(1);
    trigger.set(2);
    assert_eq!(cleanups.get(), 2);
}

#[test]
fn reused_slots_do_not_confuse_old_handles() {
    let (old, owner) = root(|| signal(1));
    owner.dispose();
    let (new, _) = root(|| signal(2));
    assert!(!old.is_alive());
    assert_eq!(new.get(), 2);
}

#[test]
fn context_is_found_by_children() {
    #[derive(Clone)]
    struct Theme(&'static str);
    root(|| {
        provide_context(Theme("dark"));
        let (found, _) = root(|| use_context::<Theme>().map(|t| t.0));
        assert_eq!(found, None, "a separate root does not see the context");
        let child = Owner::new_child();
        assert_eq!(
            child.run(|| use_context::<Theme>().map(|t| t.0)),
            Some("dark")
        );
    });
}

#[test]
fn memo_survives_its_own_reruns() {
    let a = signal(1);
    let b = memo(move || a.get() + 1);
    let c = memo(move || b.get() * 10);
    a.set(4);
    assert_eq!(c.get(), 50);
    a.set(5);
    assert_eq!(c.get(), 60);
}
