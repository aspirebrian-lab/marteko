//! Starting an app in the browser.

use crate::dom::{self, with_flush};
use crate::reactive::root;
use crate::view::IntoView;

/// Puts an app on the screen, replacing whatever is inside the element that
/// matches `selector` (for example server-rendered HTML).
pub fn mount<V: IntoView>(selector: &str, app: impl FnOnce() -> V) {
    #[cfg(target_arch = "wasm32")]
    crate::platform::wasm::install_panic_hook();

    let selector = selector.to_string();
    // The app lives as long as the page, so its owner is never disposed.
    let _ = root(move || {
        with_flush(move || {
            let view = app().into_view();
            dom::mount(&selector, &view.nodes());
        })
    });
}

/// Data the server embedded in the page (`<script id="marteko-data">`), so the
/// app can show content immediately without a first network request.
pub fn initial_data() -> Option<String> {
    crate::platform::initial_data()
}

/// Declares the browser entry point of an app.
///
/// ```ignore
/// fn app() -> View { p().text("Hello").into() }
///
/// marteko::main!(app);
/// ```
///
/// In the browser, `marteko.js` loads the WebAssembly file and calls the
/// function this macro creates, which mounts `app` into `<div id="app">`.
#[macro_export]
macro_rules! main {
    ($app:expr) => {
        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn marteko_main() {
            $crate::mount("#app", $app);
        }
    };
}
