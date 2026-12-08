# The Marteko guide

Everything Marteko can do, one building block at a time. Every example uses

```rust
use marteko::prelude::*;
use marteko::ui::*;
```

## 1. Components and elements

A component is a plain function that returns a `View`. It runs **once**.

```rust
fn greeting(name: &str) -> View {
    div()
        .class("greeting")
        .attr("title", "Hello")
        .child((h2().text("Hello"), p().text(format!("Nice to see you, {name}."))))
        .into_view()
}
```

- Every HTML tag has a function: `div()`, `p()`, `button()`, `input()`, ...
  (`main` is `main_el()`). Any other tag: `el("my-tag")`.
- `.child(...)` takes an element, text, a number, a signal, a closure, an
  `Option`, a `Vec`, or a tuple of those. `.children(iter)` takes an iterator.
- End with `.into_view()` (or `.into()` when the return type is `View`).
- A `bool` attribute value adds the attribute when true and removes it when false.
- In `match` arms that return different elements, call `.into_view()` on each.

## 2. State: signals, memos, effects

```rust
let count = signal(0);                         // a value that can change
let double = memo(move || count.get() * 2);    // derived, cached
effect(move || println!("count is {}", count.get())); // runs on every change

count.set(5);
count.update(|n| *n += 1);                     // change in place
let n = count.get();                           // read (and subscribe)
let len = list.with(|items| items.len());      // read without copying
batch(|| { a.set(1); b.set(2); });             // effects run once afterwards
```

Signals are `Copy`: use them in as many `move` closures as you like.

## 3. What updates on screen

Only the parts you write as **closures** or **signals** update:

```rust
p().child(count)                                         // a signal: updates
p().child(move || format!("{} items", count.get()))      // a closure: updates
p().text(count.get().to_string())                        // a value: never updates
```

Attributes, classes and styles:

```rust
button()
    .attr("type", "button")                                   // fixed
    .attr("aria-pressed", reactive(move || if on.get() { "true" } else { "false" })) // reactive: wrap in reactive(...)
    .class("big")                                             // fixed classes
    .class_when("active", move || on.get())                   // one class, toggled
    .style("--progress", reactive(move || format!("{}%", p.get())))
    .disabled(move || busy.get())
```

## 4. Events and forms

```rust
button().text("Save").on_click(move |_| save());
input().bind_value(name);                       // two-way: shows and updates `name`
input().on_input(move |text| search.set(text));
textarea().on_keydown(move |e| {
    if e.is_plain_enter() {                     // Enter without Shift
        e.prevent_default();
        send();
    }
});
form().on_submit(move || send());               // the page does not reload
```

The handler gets an `Event` with `value`, `key`, `checked`, `shift`, `ctrl`,
`scroll_top`, `client_height`, `scroll_height` and `distance_from_bottom()`.

## 5. Showing, switching, lists

```rust
// Shown while true. Rebuilt only when the condition flips.
show(move || logged_in.get(), || p().text("Welcome back"))

// One of two.
show_else(move || loading.get(), || spinner(), || p().text("Done"))

// A different view per value. Rebuilt only when the value changes.
switch(move || tab.get(), |tab| match tab {
    0 => p().text("First").into_view(),
    _ => p().text("Other").into_view(),
})

// A keyed list: rows are reused, only changes touch the page.
ul().child(each(
    move || todos.get(),        // the items
    |todo| todo.id,             // a stable key per item
    |todo| li().text(todo.title),
))
```

`each` needs items that are `Clone + PartialEq`. When an item with the same
key gets a different value, only that row is rebuilt. Big items: store them as
`Rc<T>` so copying the list only copies pointers.

## 6. Sharing state: context

```rust
#[derive(Clone, Copy)]
struct Store { user: Signal<String> }

fn app() -> View {
    provide_context(Store { user: signal("Ada".into()) });
    profile()
}

fn profile() -> View {
    let store = expect_context::<Store>();   // any component further down
    p().child(store.user).into_view()
}
```

## 7. Cleaning up

Everything a component creates belongs to it and disappears with it:
signals, effects, event handlers, timers, live streams, and replies to its
requests. For your own things:

```rust
on_cleanup(move || println!("bye"));
```

## 8. Talking to a server

```rust
use marteko::net;
use marteko::json::{Json, parse};

net::get("/api/items", move |res| {
    if res.ok() {
        let json = parse(&res.body).unwrap();
        // json.get("name").as_str(), json.as_array(), ...
    }
});

let body = Json::object([("title", Json::from("Milk"))]).to_string();
net::post_json("/api/items", &body, move |res| {
    if !res.ok() { toast_error("Could not save"); }
});

// A live stream (Server-Sent Events). Closes with its component.
net::subscribe("/api/events", move |data| { /* one message */ });
```

`res.status == 0` means the server could not be reached.
With `marteko dev`, `/api/...` goes to the backend in `Marteko.toml`.

## 9. Routing

The part of the URL after `#` is the route: `http://localhost:3000/#/settings`.

```rust
use marteko::router;

switch(router::path, |path| match path.as_str() {
    "/settings" => settings_page(),
    _ => home_page(),
})

a().attr("href", router::href("/settings")).text("Settings")
router::navigate("/settings");
```

## 10. Browser services

```rust
use marteko::browser;

browser::storage_set("theme", "dark");          // localStorage
let theme = browser::storage_get("theme");      // Option<String>
browser::set_timeout(1000, move || done.set(true));
browser::log("hello");                          // the browser console
browser::now_ms();                              // the time
```

## 11. Components (`marteko::ui`)

```rust
Button::new("Save").primary().icon(Icon::Check).loading(move || busy.get()).on_click(...)
Button::new("Delete").danger()        // also .ghost(), .small(), .large(), .submit()
Button::icon_only(Icon::Plus, "Add")  // the label is for screen readers and the tooltip

TextField::new("Email", email).kind("email").placeholder("you@example.com")
    .hint("We never share it").error(move || /* Option<String> */ None)
TextArea::new(text).placeholder("Write something")   // grows with its content
Switch::new("Notifications", on)
Segmented::new(size, "Size").option("s", "Small").option("l", "Large")
Tabs::new(selected).tab("One", || p().text("1")).tab("Two", || p().text("2"))

Dialog::new(open, "Delete?").description("This cannot be undone.")
    .body(|| p().text("..."))
    .actions(move || (Button::new("Cancel").on_click(move |_| open.set(false)), Button::new("Delete").danger()))

toaster()             // once, near the top of the app
toast("Saved");       // anywhere below it
toast_error("Oops");

Avatar::new("Ada Lovelace")      Badge::new(3).tone(Tone::Spark)
Card::new().title("Stats").child(...)
EmptyState::new(Icon::Bolt, "Nothing here").text("...").action(Button::new("Add"))
VirtualList::new(|| 100_000, 40.0, |i| div().text(format!("Row {i}"))).height(400.0)
ThemeSwitch                      // light / dark / system
stack()  row()                   // layout helpers with even gaps
icon(Icon::Send)  spinner()  skeleton("120px", "14px")  keycap("Enter")  tooltip("Hi", child)
```

## 12. Styling

`public/styles.css` is yours. Marteko's styles live in CSS layers, so yours win.

```css
:root { --mk-spark: oklch(0.8 0.2 330); --mk-radius: 4px; }  /* change tokens */
.mk-button { text-transform: uppercase; }                    /* override a component */
```

All tokens start with `--mk-` (colours, spacing `--mk-1` to `--mk-10`, radius,
type sizes). See `marteko/assets/marteko.css`.

## 13. Testing

Tests run without a browser, in `tests/`, with `cargo test`:

```rust
use marteko::testing::{self, mount_test};

#[test]
fn saving_works() {
    let app = mount_test(my_app::app);
    app.input("input", "Milk");
    app.click("button[type=submit]");
    let request = testing::last_request().unwrap();
    assert_eq!(request.url, "/api/items");
    testing::respond(request.id, 201, r#"{"id":1,"title":"Milk"}"#);
    assert_eq!(app.count("li"), 1);
}
```

`app.text_of(selector)`, `app.attr(selector, name)`, `app.exists(...)`,
`app.key(selector, "Enter")`, `testing::set_hash("#/settings")`,
`testing::push_stream_message(url, data)`, `testing::run_timers()`.
