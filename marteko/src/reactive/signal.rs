//! Signals: values that can change.

use std::fmt;
use std::marker::PhantomData;

use super::runtime::{SignalId, with_runtime};

/// A value that can change and remembers who reads it.
///
/// A `Signal` is tiny: an index into the runtime plus a generation number.
/// That is why it is `Copy`: use it in as many closures as you like, with no
/// `.clone()`.
///
/// ```
/// use marteko::prelude::*;
///
/// let name = signal(String::from("Ada"));
/// name.set(String::from("Grace"));
/// assert_eq!(name.get(), "Grace");
/// ```
pub struct Signal<T> {
    pub(crate) id: SignalId,
    // `PhantomData` remembers the type `T` for the compiler without storing a
    // `T`. `fn() -> T` (instead of `T`) keeps `Signal` `Copy` for every `T`.
    ty: PhantomData<fn() -> T>,
}

// Written by hand instead of `#[derive]`: a derive would require `T: Copy`,
// but we only ever copy the handle, never the value.
impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Signal<T> {}

impl<T> PartialEq for Signal<T> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl<T> Eq for Signal<T> {}

/// Creates a signal with a starting value.
///
/// The signal belongs to the current owner (usually the component that
/// creates it) and is freed when that owner is disposed.
pub fn signal<T: 'static>(value: T) -> Signal<T> {
    Signal {
        id: with_runtime(|rt| rt.create_signal(value)),
        ty: PhantomData,
    }
}

impl<T: 'static> Signal<T> {
    /// Returns a copy of the value.
    ///
    /// Inside an effect, memo or reactive view, this also subscribes: the
    /// code runs again when the value changes.
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        self.with(T::clone)
    }

    /// Reads the value without copying it. Handy for big values:
    /// `messages.with(|list| list.len())`.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        with_runtime(|rt| rt.track(self.id));
        self.with_untracked(f)
    }

    /// Reads the value without subscribing.
    pub fn with_untracked<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let value = with_runtime(|rt| rt.value(self.id));
        let borrowed = value.borrow();
        f(borrowed
            .downcast_ref::<T>()
            .expect("Marteko: a signal holds a different type than expected"))
    }

    /// Returns a copy of the value without subscribing.
    pub fn get_untracked(&self) -> T
    where
        T: Clone,
    {
        self.with_untracked(T::clone)
    }

    /// Replaces the value and wakes up everything that reads it.
    pub fn set(&self, new_value: T) {
        self.update(|value| *value = new_value);
    }

    /// Replaces the value only if it is different. Saves work downstream.
    pub fn set_if_changed(&self, new_value: T)
    where
        T: PartialEq,
    {
        if self.with_untracked(|old| *old != new_value) {
            self.set(new_value);
        }
    }

    /// Changes the value in place, without copying it first:
    /// `count.update(|n| *n += 1)`.
    pub fn update(&self, f: impl FnOnce(&mut T)) {
        let value = with_runtime(|rt| rt.value(self.id));
        {
            let mut borrowed = value.borrow_mut();
            f(borrowed
                .downcast_mut::<T>()
                .expect("Marteko: a signal holds a different type than expected"));
        } // The borrow ends here, before the effects that read the value run.
        with_runtime(|rt| rt.notify(self.id));
    }

    /// Is the signal still alive? False after its owner was disposed.
    pub fn is_alive(&self) -> bool {
        with_runtime(|rt| rt.signal_alive(self.id))
    }
}

/// Makes `format!("{count}")` work. Inside an effect this counts as a read.
impl<T: fmt::Display + 'static> fmt::Display for Signal<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.with(|value| fmt::Display::fmt(value, f))
    }
}

/// Shows the value for debugging, without subscribing.
impl<T: fmt::Debug + 'static> fmt::Debug for Signal<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_alive() {
            self.with_untracked(|value| f.debug_tuple("Signal").field(value).finish())
        } else {
            f.write_str("Signal(<disposed>)")
        }
    }
}
