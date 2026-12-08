//! Effects, batching and untracked reads.

use super::runtime::with_runtime;
use super::signal::{Signal, signal};

/// Runs code now, and again every time a signal it reads changes.
///
/// Marteko finds out by itself which signals the code reads; there is no list
/// of dependencies to keep up to date.
///
/// ```
/// use marteko::prelude::*;
///
/// let name = signal("Ada");
/// effect(move || println!("Hello, {}!", name.get())); // prints "Hello, Ada!"
/// name.set("Grace");                                   // prints "Hello, Grace!"
/// ```
///
/// `move ||` creates a closure: a function without a name. `move` means the
/// closure takes the variables it uses (here `name`) with it. Signals are
/// `Copy`, so it takes a copy and `name` stays usable outside the closure.
pub fn effect(f: impl FnMut() + 'static) {
    with_runtime(|rt| rt.create_effect(f));
}

/// A signal that always has what `f` gives.
pub fn follow<T: PartialEq + Default + 'static>(f: impl Fn() -> T + 'static) -> Signal<T> {
    let s = signal(T::default());
    effect(move || s.set_if_changed(f()));
    s
}

/// Makes several changes at once; effects run afterwards, once.
///
/// ```
/// use marteko::prelude::*;
///
/// let first = signal("Ada");
/// let last = signal("Lovelace");
/// effect(move || println!("{} {}", first.get(), last.get()));
///
/// // Without `batch` the effect would run twice, once with "Grace Lovelace".
/// batch(|| {
///     first.set("Grace");
///     last.set("Hopper");
/// });
/// ```
pub fn batch<R>(f: impl FnOnce() -> R) -> R {
    with_runtime(|rt| rt.batch(f))
}

/// Reads signals without making the current effect depend on them.
///
/// ```
/// use marteko::prelude::*;
///
/// let count = signal(0);
/// let step = signal(1);
/// // Runs again when `count` changes, but not when `step` changes.
/// effect(move || {
///     let s = untrack(|| step.get());
///     println!("{} (step {s})", count.get());
/// });
/// ```
pub fn untrack<R>(f: impl FnOnce() -> R) -> R {
    with_runtime(|rt| rt.untrack(f))
}
