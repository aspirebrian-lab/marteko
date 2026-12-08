//! Fine-grained reactivity: signals, memos, effects and owners.
//!
//! Reading order: `signal.rs`, `effect.rs`, `memo.rs`, `owner.rs`, and
//! finally `runtime.rs`, the engine underneath.

mod effect;
mod memo;
mod owner;
mod runtime;
mod signal;

pub use effect::{batch, effect, follow, untrack};
pub use memo::{Memo, memo};
pub use owner::{
    Owner, expect_context, live_effect_count, on_cleanup, provide_context, root, use_context,
};
pub use signal::{Signal, signal};

pub(crate) use owner::with_no_owner;
