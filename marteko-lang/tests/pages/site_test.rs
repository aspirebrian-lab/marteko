use marteko::testing::{go, mount_test, title};

#[test]
fn pages_and_parts() {
    let app = mount_test(page::__marteko_app);
    assert_eq!((app.text_of("h1").as_str(), title().as_str()), ("Start", ""));
    assert_eq!(app.text_of("a[aria-current=page]"), "Home");

    // What a part got follows the page. Every part keeps its own things.
    app.click("#click");
    let numbers: String = app.text();
    assert!(numbers.contains("1, twice 2") && numbers.contains("3, twice 6"), "{numbers}");
    app.click(".counted button");
    assert!(app.text().contains("clicks is open") && !app.text().contains("fixed is open"), "{}", app.html());
    assert_eq!(app.count(".found"), 2);
    app.input("input", "Li");
    assert_eq!(app.text_of(".found"), "Lists");
    assert_eq!(app.count(".found"), 1);

    // Another page, with the same names for other things.
    assert!(go("/docs/lists"));
    assert_eq!((app.text_of("h1").as_str(), title().as_str()), ("Lists", "Lists"));
    assert_eq!(app.text_of("a[aria-current=page]"), "Lists");
    app.click("button");
    assert_eq!(app.text_of("#own"), "110");
    assert_eq!(app.attr(".back", "href").as_deref(), Some("/"));

    // The examples, in colours.
    let code = app.text_of("pre");
    assert!(code.starts_with("// An example, as it is.\nList of Text names = list \"Ann\", \"Bob\"\n\nfor each"), "{code}");
    assert!(code.ends_with("\n    print \"Hi {name}!\""), "{code}");
    assert_eq!(app.text_of(".mk-code-note"), "// An example, as it is.");
    assert_eq!(app.text_of("figure figcaption"), "shop.mko");
}

#[test]
fn html_for_every_page() {
    let template = "<html><head><title>Site</title></head><body><div id=\"app\"></div></body></html>";

    let files = marteko::ssr::pages(template, &page::__PAGES);

    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["index.html", "docs/lists/index.html", "404.html"]);
    let lists = &files[1].1;
    assert!(lists.contains("<title>Lists | Site</title>") && lists.contains("content=\"How lists work\""), "{lists}");
    assert!(lists.contains("<h1>Lists</h1>"), "{lists}");
}

#[test]
fn an_address_that_does_not_exist() {
    let app = mount_test(page::__marteko_app);

    assert!(!go("/nowhere"));

    // The browser asks the web server, and that shows the page at /404.
    assert_eq!(app.text_of("h1"), "Start");
    go("/404");
    assert_eq!(app.text_of("h1"), "Nothing here");
}
