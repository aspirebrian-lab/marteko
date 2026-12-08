use marteko::testing::{go, mount_test, title};

#[test]
fn links_and_numeric_paths() {
    let app = mount_test(page::__marteko_app);
    assert_eq!(app.attr(".chosen", "href").as_deref(), Some("/pens/3"));
    assert_eq!(app.attr(".chosen", "id"), None);
    app.click("button");
    assert_eq!(app.attr(".chosen", "href").as_deref(), Some("/pens/8"));
    assert!(go("/pens/3"));
    assert_eq!(app.text_of("p"), "Pen 3");
    assert_eq!(title(), "Pen details");
    assert_eq!(app.text_of("a[aria-current=page]"), "Current pen");
    assert!(go("/pens/8/"));
    assert_eq!(app.text_of("p"), "Pen 8");
    assert!(!go("/pens/not-a-number"));
    assert!(!go("/pens/9223372036854775808"));
    assert!(!go("/pens/8/extra"));
    assert!(go("/pens/1"));
    assert_eq!(app.text_of("h1"), "First pen");
}
