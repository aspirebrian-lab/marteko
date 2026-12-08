//! Owners: who cleans up what.
//!
//! Every component runs inside an owner. Signals, effects, event handlers and
//! timers created there belong to it. When the component leaves the screen,
//! Marteko disposes its owner and everything goes with it. You rarely touch
//! owners yourself; `root`, `on_cleanup` and contexts are the useful parts.

use std::any::{Any, TypeId};
use std::rc::Rc;

use super::runtime::{OwnerId, with_runtime};

/// A handle to an owner. `Copy`, like signals.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Owner(pub(crate) OwnerId);

impl Owner {
    /// The owner that is current right now, if any.
    pub fn current() -> Option<Owner> {
        with_runtime(|rt| rt.current_owner()).map(Owner)
    }

    /// Creates a new owner below the current one.
    pub fn new_child() -> Owner {
        Owner(with_runtime(|rt| {
            let parent = rt.current_owner();
            rt.create_owner(parent)
        }))
    }

    /// Runs `f` with this owner as the current owner.
    pub fn run<R>(&self, f: impl FnOnce() -> R) -> R {
        let id = self.0;
        with_runtime(|rt| rt.with_owner(Some(id), f))
    }

    /// Runs `f` with this owner, while the running effect keeps tracking
    /// the signals `f` reads.
    pub(crate) fn run_tracked<R>(&self, f: impl FnOnce() -> R) -> R {
        let id = self.0;
        with_runtime(|rt| rt.with_owner_tracked(id, f))
    }

    /// Disposes the owner and everything it owns.
    pub fn dispose(&self) {
        with_runtime(|rt| rt.dispose_owner(self.0));
    }

    /// False after `dispose`.
    pub fn is_alive(&self) -> bool {
        with_runtime(|rt| rt.owner_alive(self.0))
    }
}

/// Runs `f` inside a fresh top-level owner. Returns the result and the owner,
/// so you can dispose everything later.
///
/// ```
/// use marteko::prelude::*;
///
/// let (count, owner) = root(|| signal(1));
/// assert_eq!(count.get(), 1);
/// owner.dispose(); // `count` is freed now
/// assert!(!count.is_alive());
/// ```
pub fn root<R>(f: impl FnOnce() -> R) -> (R, Owner) {
    let owner = Owner(with_runtime(|rt| rt.create_owner(None)));
    (owner.run(f), owner)
}

/// Runs `f` when the current owner is disposed (or, inside an effect,
/// before the effect runs again). Use it to stop timers and subscriptions.
pub fn on_cleanup(f: impl FnOnce() + 'static) {
    with_runtime(|rt| rt.on_cleanup(Box::new(f)));
}

/// Makes a value available to every component below this one.
///
/// ```
/// use marteko::prelude::*;
///
/// #[derive(Clone, Copy)]
/// struct Theme { dark: Signal<bool> }
///
/// root(|| {
///     provide_context(Theme { dark: signal(true) });
///     // ...any component further down:
///     let theme = use_context::<Theme>().unwrap();
///     assert!(theme.dark.get());
/// });
/// ```
pub fn provide_context<T: Clone + 'static>(value: T) {
    let value: Rc<dyn Any> = Rc::new(value);
    with_runtime(|rt| rt.provide_context(value));
}

/// Finds the nearest value of type `T` provided by an owner above this one.
pub fn use_context<T: Clone + 'static>() -> Option<T> {
    with_runtime(|rt| rt.use_context(TypeId::of::<T>()))
        .and_then(|value| value.downcast_ref::<T>().cloned())
}

/// Like `use_context`, but panics with a clear message if nothing was provided.
pub fn expect_context<T: Clone + 'static>() -> T {
    use_context::<T>().unwrap_or_else(|| {
        panic!(
            "Marteko: no context of type `{}` was provided above this component.",
            std::any::type_name::<T>()
        )
    })
}

pub(crate) fn with_no_owner<R>(f: impl FnOnce() -> R) -> R {
    with_runtime(|rt| rt.with_owner(None, f))
}

/// Number of live effects. Tests use this to prove that nothing leaks.
pub fn live_effect_count() -> usize {
    with_runtime(|rt| rt.live_effects())
}
