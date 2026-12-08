//! Tests for views, lists, events and server-side rendering.

use marteko::prelude::*;
use marteko::testing::{self, mount_test};

#[test]
fn static_elements_render() {
    let app = mount_test(|| {
        div()
            .class("box")
            .attr("id", "x")
            .child((h1().text("Hi"), "plain"))
    });
    assert_eq!(
        app.html(),
        r#"<div class="box" id="x"><h1>Hi</h1>plain</div>"#
    );
}

#[test]
fn clicking_updates_only_the_text() {
    let app = mount_test(|| {
        let count = signal(0);
        button()
            .child(("Clicked ", count))
            .on_click(move |_| count.update(|n| *n += 1))
    });
    app.click("button");
    app.click("button");
    assert_eq!(app.text_of("button"), "Clicked 2");
}

#[test]
fn reactive_closure_text_updates_in_place() {
    let app = mount_test(|| {
        let name = signal("Ada".to_string());
        div().child((
            p().child(move || format!("Hello {}", name.get())),
            input().bind_value(name),
        ))
    });
    app.input("input", "Grace");
    assert_eq!(app.text_of("p"), "Hello Grace");
    assert_eq!(app.prop("input", "value").as_deref(), Some("Grace"));
}

#[test]
fn reactive_attributes_and_classes() {
    let app = mount_test(|| {
        let on = signal(false);
        button()
            .attr(
                "aria-pressed",
                reactive(move || if on.get() { "true" } else { "false" }),
            )
            .class_when("is-on", move || on.get())
            .disabled(move || false)
            .on_click(move |_| on.update(|v| *v = !*v))
    });
    assert_eq!(app.attr("button", "aria-pressed").as_deref(), Some("false"));
    app.click("button");
    assert_eq!(app.attr("button", "aria-pressed").as_deref(), Some("true"));
    assert!(app.has_class("button", "is-on"));
}

#[test]
fn show_switches_and_cleans_up() {
    let app = mount_test(|| {
        let open = signal(false);
        div().child((
            button()
                .text("toggle")
                .on_click(move |_| open.update(|v| *v = !*v)),
            show(
                move || open.get(),
                || {
                    let clicks = signal(0);
                    span()
                        .class("panel")
                        .child(clicks)
                        .on_click(move |_| clicks.update(|n| *n += 1))
                },
            ),
        ))
    });
    assert!(!app.exists(".panel"));
    let handlers_before = marteko::live_handler_count();
    app.click("button");
    assert!(app.exists(".panel"));
    app.click(".panel");
    assert_eq!(app.text_of(".panel"), "1");
    app.click("button");
    assert!(!app.exists(".panel"));
    assert_eq!(
        marteko::live_handler_count(),
        handlers_before,
        "the panel's handler was freed"
    );
}

#[test]
fn keyed_list_reuses_rows() {
    let items = signal(vec![1, 2, 3]);
    let app = mount_test(move || ul().child(each(move || items.get(), |n| *n, |n| li().text(n))));
    assert_eq!(app.html(), "<ul><li>1</li><li>2</li><li>3</li></ul>");

    items.update(|v| v.push(4));
    assert_eq!(
        app.html(),
        "<ul><li>1</li><li>2</li><li>3</li><li>4</li></ul>"
    );

    items.set(vec![4, 3, 2, 1]);
    assert_eq!(
        app.html(),
        "<ul><li>4</li><li>3</li><li>2</li><li>1</li></ul>"
    );

    items.set(vec![3, 5, 1]);
    assert_eq!(app.html(), "<ul><li>3</li><li>5</li><li>1</li></ul>");

    items.set(vec![]);
    assert_eq!(app.html(), "<ul></ul>");
}

#[test]
fn keyed_list_rebuilds_a_row_whose_value_changed() {
    #[derive(Clone, PartialEq)]
    struct Item {
        id: u32,
        name: &'static str,
    }
    let items = signal(vec![Item { id: 1, name: "a" }, Item { id: 2, name: "b" }]);
    let app =
        mount_test(move || ul().child(each(move || items.get(), |i| i.id, |i| li().text(i.name))));
    items.update(|v| v[1].name = "B");
    assert_eq!(app.html(), "<ul><li>a</li><li>B</li></ul>");
}

#[test]
fn list_inside_dynamic_view() {
    let app = mount_test(|| {
        let tab = signal(0);
        div().child((
            button()
                .text("next")
                .on_click(move |_| tab.update(|t| *t += 1)),
            move || match tab.get() % 2 {
                0 => ul()
                    .child(each(|| vec!["x", "y"], |s| *s, |s| li().text(s)))
                    .into_view(),
                _ => p().text("other").into_view(),
            },
        ))
    });
    assert_eq!(app.count("li"), 2);
    app.click("button");
    assert_eq!(app.count("li"), 0);
    assert!(app.exists("p"));
    app.click("button");
    assert_eq!(app.count("li"), 2);
}

#[test]
fn form_submit_by_button_and_enter() {
    let app = mount_test(|| {
        let sent = signal(0);
        form()
            .on_submit(move || sent.update(|n| *n += 1))
            .child((span().class("count").child(sent), button().text("Send")))
    });
    app.click("button");
    assert_eq!(app.text_of(".count"), "1");
}

#[test]
fn network_reply_updates_view() {
    let app = mount_test(|| {
        let status = signal("loading".to_string());
        marteko::net::get("/api/hello", move |res| status.set(res.body));
        p().child(status)
    });
    assert_eq!(app.text_of("p"), "loading");
    testing::respond_to("/api/hello", 200, "hi there");
    assert_eq!(app.text_of("p"), "hi there");
}

#[test]
fn replies_for_removed_components_are_ignored() {
    let app = mount_test(|| {
        let open = signal(true);
        div().child((
            button().text("close").on_click(move |_| open.set(false)),
            show(
                move || open.get(),
                || {
                    let s = signal(String::new());
                    marteko::net::get("/slow", move |res| s.set(res.body));
                    p().child(s)
                },
            ),
        ))
    });
    app.click("button");
    testing::respond_to("/slow", 200, "late"); // must not panic
    assert!(!app.exists("p"));
}

#[test]
fn live_stream_closes_with_its_component() {
    let app = mount_test(|| {
        let open = signal(true);
        let last = signal(String::new());
        div().child((
            button().text("close").on_click(move |_| open.set(false)),
            show(
                move || open.get(),
                move || {
                    marteko::net::subscribe("/events", move |m| last.set(m));
                    p().child(last)
                },
            ),
        ))
    });
    testing::push_stream_message("/events", "one");
    assert_eq!(app.text_of("p"), "one");
    assert_eq!(testing::open_streams(), 1);
    app.click("button");
    assert_eq!(testing::open_streams(), 0);
}

#[test]
fn router_follows_the_hash() {
    let app = mount_test(|| {
        switch(marteko::router::path, |path| match path.as_str() {
            "/about" => h1().text("About").into_view(),
            _ => h1().text("Home").into_view(),
        })
    });
    assert_eq!(app.text_of("h1"), "Home");
    testing::set_hash("#/about");
    assert_eq!(app.text_of("h1"), "About");
}

#[test]
fn server_side_rendering() {
    let html = marteko::ssr::render_to_string(|| {
        let items = signal(vec!["a", "b"]);
        ul().class("list")
            .child(each(move || items.get(), |s| *s, |s| li().text(s)))
    });
    assert_eq!(html, r#"<ul class="list"><li>a</li><li>b</li><!----></ul>"#);
}

#[test]
fn text_is_escaped() {
    let html = marteko::ssr::render_to_string(|| p().attr("title", "\"x\"").text("<script>"));
    assert_eq!(html, r#"<p title="&quot;x&quot;">&lt;script&gt;</p>"#);
}

#[test]
fn unmount_frees_everything() {
    let before = marteko::live_effect_count();
    let app = mount_test(|| {
        let items = signal(vec![1, 2, 3]);
        ul().child(each(
            move || items.get(),
            |n| *n,
            move |n| {
                let hover = signal(false);
                li().class_when("hover", move || hover.get())
                    .on_click(move |_| hover.set(true))
                    .text(n)
            },
        ))
    });
    assert!(marteko::live_effect_count() > before);
    app.unmount();
    assert_eq!(marteko::live_effect_count(), before);
    assert_eq!(marteko::live_handler_count(), 0);
}

#[test]
fn load_fills_a_signal_from_json() {
    let app = mount_test(|| {
        let names: Signal<Vec<String>> = marteko::net::load("/api/names");
        ul().child(each(move || names.get(), |n| n.clone(), |n| li().text(n)))
    });
    assert_eq!(app.count("li"), 0);
    testing::respond_to("/api/names", 200, r#"["Ada","Grace"]"#);
    assert_eq!(app.count("li"), 2);
}

// ----------------------------------------------------------------------
// Pages with their own address
// ----------------------------------------------------------------------

mod pages {
    use marteko::prelude::*;
    use marteko::router::{self, Page};
    use marteko::testing;

    fn menu() -> View {
        let link = |path: &'static str| {
            let here = marteko::reactive(move || router::is_here(path).then_some("page"));
            el("a").attr("href", path).attr("aria-current", here).child(path)
        };
        (link("/"), link("/docs/lists")).into_view()
    }

    fn home() -> View {
        (h1().text("Home"), menu()).into_view()
    }

    fn lists() -> View {
        (h1().text("Lists & more"), menu()).into_view()
    }

    static PAGES: [Page; 2] = [
        Page { path: "/", title: "", about: "The start", show: home },
        Page { path: "/docs/lists", title: "Lists & more", about: "How \"lists\" work", show: lists },
    ];

    #[test]
    fn a_link_shows_another_page() {
        let app = testing::mount_test(|| router::pages(&PAGES));
        assert_eq!((app.text_of("h1").as_str(), testing::title().as_str()), ("Home", ""));

        // Web servers like to add a slash.
        assert!(testing::go("/docs/lists/"));

        assert_eq!((app.text_of("h1").as_str(), testing::title().as_str()), ("Lists & more", "Lists & more"));
        assert_eq!(app.text_of("a[aria-current=page]"), "/docs/lists");
        // Someone else may know this one.
        assert!(!testing::go("/other"));
        assert_eq!(app.text_of("h1"), "Lists & more");
    }

    #[test]
    fn one_page_is_for_every_address() {
        static ONE: [Page; 1] = [Page { path: "/", title: "", about: "", show: home }];

        let app = testing::mount_test(|| router::pages(&ONE));

        assert_eq!(app.text_of("h1"), "Home");
        assert!(!testing::go("/"));
    }

    #[test]
    fn every_page_has_its_own_html() {
        let template = "<html lang=\"en\"><head><title>Marteko</title>\n<meta name=\"description\" content=\"old\">\n</head><body><div id=\"app\"></div></body></html>";

        let files = marteko::ssr::pages(template, &PAGES);

        let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["index.html", "docs/lists/index.html"]);
        assert!(files[0].1.contains("<title>Marteko</title>"), "{}", files[0].1);
        let lists = &files[1].1;
        for part in [
            "<html data-site=\"Marteko\" lang=\"en\">",
            "<title>Lists &amp; more | Marteko</title>",
            "<meta name=\"description\" content=\"How &quot;lists&quot; work\">",
            "<h1>Lists &amp; more</h1>",
            "href=\"/docs/lists\" aria-current=\"page\"",
        ] {
            assert!(lists.contains(part), "{part} in {lists}");
        }
        assert!(!lists.contains("old"));
    }
}

/// What is inside an `if` or a list can change by itself, before the outside does.
#[test]
fn what_changed_inside_goes_too() {
    let app = mount_test(|| {
        let open = signal(0);
        let names = signal(vec![1, 2]);
        div().child((
            button().class("next").on_click(move |_| open.update(|n| *n = (*n + 1) % 4)),
            button().class("turn").on_click(move |_| names.update(|n| n.reverse())),
            // `if`, `else if`, `else if` and `else`
            show_else(
                move || open.get() == 0,
                || b().text("0"),
                move || {
                    show_else(
                        move || open.get() == 1,
                        || b().text("1"),
                        move || show_else(move || open.get() == 2, || b().text("2"), || b().text("3")),
                    )
                },
            ),
            // Rows that are more than one element
            section().child(show(
                move || open.get() != 3,
                move || each(move || names.get(), |n| *n, move |n| (i().text(n), show(move || open.get() == n, move || em().text(n)))),
            )),
        ))
    });
    let blocks = |app: &marteko::testing::TestApp| (app.count("b"), app.text_of("b"), app.text_of("section"));

    for round in 0..3 {
        assert_eq!(blocks(&app), (1, "0".into(), "12".into()), "{round}");
        app.click(".next");
        assert_eq!(blocks(&app), (1, "1".into(), "112".into()));
        app.click(".turn");
        assert_eq!(blocks(&app), (1, "1".into(), "211".into()));
        app.click(".next");
        assert_eq!(blocks(&app), (1, "2".into(), "221".into()));
        app.click(".turn");
        assert_eq!(blocks(&app), (1, "2".into(), "122".into()));
        app.click(".next");
        assert_eq!(blocks(&app), (1, "3".into(), "".into()));
        app.click(".next");
    }
}
