//! Memos: derived values.

use std::cell::Cell;
use std::fmt;
use std::rc::Rc;

use super::effect::effect;
use super::signal::{Signal, signal};

/// A value computed from other signals.
///
/// A memo only recomputes when its inputs change. If the new result equals
/// the old one, its readers are not woken up at all. That saves work further
/// down the line.
///
/// ```
/// use marteko::prelude::*;
///
/// let price = signal(10);
/// let amount = signal(3);
/// let total = memo(move || price.get() * amount.get());
///
/// assert_eq!(total.get(), 30);
/// amount.set(4);
/// assert_eq!(total.get(), 40);
/// ```
pub struct Memo<T> {
    // Inside, a memo is a plain signal that only Marteko writes to.
    signal: Signal<T>,
}

impl<T> Clone for Memo<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Memo<T> {}

/// Creates a memo. `T` must be `Clone` (to hand out copies) and
/// `PartialEq` (to see whether a new result is really different).
pub fn memo<T>(mut compute: impl FnMut() -> T + 'static) -> Memo<T>
where
    T: Clone + PartialEq + 'static,
{
    // An effect computes the value and stores it in a signal. On the first
    // run the signal does not exist yet, so the effect creates it.
    //
    // The signal must belong to the *outer* owner, not to the effect: the
    // effect clears what it owns before each re-run.
    let owner = crate::reactive::Owner::current();
    let slot: Rc<Cell<Option<Signal<T>>>> = Rc::new(Cell::new(None));
    let slot_in_effect = Rc::clone(&slot);

    effect(move || {
        let new_value = compute();
        match slot_in_effect.get() {
            None => {
                let s = match owner {
                    Some(owner) => owner.run(|| signal(new_value)),
                    None => crate::reactive::with_no_owner(|| signal(new_value)),
                };
                slot_in_effect.set(Some(s));
            }
            Some(s) => s.set_if_changed(new_value),
        }
    });

    Memo {
        signal: slot
            .get()
            .expect("Marteko: a memo always has a value after its first run"),
    }
}

impl<T: 'static> Memo<T> {
    /// Returns a copy of the computed value (and subscribes, like `Signal::get`).
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        self.signal.get()
    }

    /// Reads the computed value without copying it.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.signal.with(f)
    }

    /// Returns a copy without subscribing.
    pub fn get_untracked(&self) -> T
    where
        T: Clone,
    {
        self.signal.get_untracked()
    }
}

impl<T: fmt::Display + 'static> fmt::Display for Memo<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.signal, f)
    }
}

impl<T: fmt::Debug + 'static> fmt::Debug for Memo<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.signal
            .with_untracked(|value| f.debug_tuple("Memo").field(value).finish())
    }
}
