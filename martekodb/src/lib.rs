//! MartekoDB for people: what they ask in words. The server is in `main.rs`, and the page of
//! `marteko data` in `marteko-server/src/screen.rs`.

pub mod words;

/// The same as in `marteko-server`, with `marteko data` too. Only the program that
/// `marteko data` makes has that: a server somewhere else does not need a page.
#[cfg(feature = "screen")]
pub fn tool(name: &str, lists: &'static [marteko_server::Table], place: &marteko_server::Place) {
    if !std::env::args().skip(1).eq(["data"]) {
        return marteko_server::tool(name, lists, place);
    }
    if let Err(e) = marteko_server::screen(name, lists, place, words::read) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    std::process::exit(0);
}
