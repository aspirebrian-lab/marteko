//! Tests for the component library.

use marteko::prelude::*;
use marteko::testing::{self, mount_test};
use marteko::ui::*;

#[test]
fn button_variants_and_loading() {
    let app = mount_test(|| {
        let busy = signal(false);
        Button::new("Save")
            .primary()
            .icon(Icon::Check)
            .loading(move || busy.get())
            .on_click(move |_| busy.set(true))
    });
    assert_eq!(
        app.attr("button", "data-variant").as_deref(),
        Some("primary")
    );
    assert_eq!(app.attr("button", "aria-busy").as_deref(), Some("false"));
    app.click("button");
    assert_eq!(app.attr("button", "aria-busy").as_deref(), Some("true"));
    assert!(app.exists("button svg.mk-icon"));
}

#[test]
fn icon_button_has_an_accessible_name() {
    let app = mount_test(|| Button::icon_only(Icon::Plus, "New channel"));
    assert_eq!(
        app.attr("button", "aria-label").as_deref(),
        Some("New channel")
    );
    assert_eq!(
        app.attr("button", "data-tip").as_deref(),
        Some("New channel")
    );
    assert!(app.attr("button", "data-icon-only").is_some());
}

#[test]
fn text_field_binds_and_validates() {
    let name = signal(String::new());
    let app = mount_test(move || {
        TextField::new("Name", name)
            .error(move || name.with(|n| n.len() > 5).then(|| "Too long".to_string()))
    });
    let input_id = app.attr("input", "id").unwrap();
    assert_eq!(app.attr("label", "for"), Some(input_id));
    assert!(!app.exists(".mk-field-error"));
    app.input("input", "Grace Hopper");
    assert_eq!(name.get(), "Grace Hopper");
    assert_eq!(app.text_of(".mk-field-error"), "Too long");
    assert_eq!(app.attr("input", "aria-invalid").as_deref(), Some("true"));
    app.input("input", "Ada");
    assert!(!app.exists(".mk-field-error"));
}

#[test]
fn dialog_builds_its_body_only_while_open() {
    let open = signal(false);
    let app = mount_test(move || {
        Dialog::new(open, "Rename")
            .body(|| p().class("inside").text("body"))
            .actions(move || Button::new("OK"))
    });
    assert!(!app.exists(".inside"), "a closed dialog has no body");
    open.set(true);
    assert!(app.exists(".inside"));
    assert_eq!(app.calls().last().map(String::as_str), Some("showModal"));
    app.click(".mk-dialog-header button"); // the close button
    assert!(!open.get());
    assert!(!app.exists(".inside"));
    assert_eq!(app.calls().last().map(String::as_str), Some("close"));
}

#[test]
fn dialog_closes_on_backdrop_click_only() {
    let open = signal(true);
    let app = mount_test(move || Dialog::new(open, "Hi").body(|| p().text("x")));
    app.click(".mk-dialog-body p");
    assert!(open.get(), "clicking content keeps it open");
    app.click("dialog");
    assert!(!open.get(), "clicking the backdrop closes it");
}

#[test]
fn tabs_switch_panels_and_respond_to_arrows() {
    let selected = signal(0);
    let app = mount_test(move || {
        Tabs::new(selected)
            .tab("One", || p().text("first"))
            .tab("Two", || p().text("second"))
    });
    assert_eq!(app.text_of("[role=tabpanel]"), "first");
    app.click("#mk-tabs-1-tab-1");
    assert_eq!(app.text_of("[role=tabpanel]"), "second");
    app.key("[role=tablist]", "ArrowRight");
    assert_eq!(selected.get(), 0);
    assert_eq!(app.text_of("[role=tabpanel]"), "first");
}

#[test]
fn toasts_appear_and_expire() {
    let app = mount_test(|| (toaster(), Button::new("Go").on_click(|_| toast("Saved"))));
    app.click(".mk-button");
    assert_eq!(app.text_of(".mk-toast-text"), "Saved");
    testing::run_timers();
    assert!(!app.exists(".mk-toast"));
}

#[test]
fn avatar_is_stable() {
    assert_eq!(Avatar::initials("Ada Lovelace"), "AL");
    assert_eq!(Avatar::initials("grace"), "G");
    assert_eq!(Avatar::hue("Ada"), Avatar::hue("Ada"));
    let app = mount_test(|| Avatar::new("Ada Lovelace").small());
    assert_eq!(app.text(), "AL");
    assert!(
        app.attr(".mk-avatar", "style")
            .unwrap()
            .contains("--mk-hue")
    );
}

#[test]
fn virtual_list_builds_only_visible_rows() {
    let app = mount_test(|| VirtualList::new(|| 100_000, 40.0, |i| span().text(i)).height(400.0));
    let built = app.count(".mk-virtual-row");
    assert!(
        built < 20,
        "only about a screen of rows exists, got {built}"
    );
    assert_eq!(
        app.attr(".mk-virtual-spacer", "style").as_deref(),
        Some("height: 4000000px")
    );

    app.fire(".mk-virtual", "scroll", || {
        let mut e = Event::new();
        e.scroll_top = 40_000.0;
        e.client_height = 400.0;
        e
    });
    let texts: Vec<String> = app
        .find_all(".mk-virtual-row")
        .iter()
        .map(|_| String::new())
        .collect();
    assert!(texts.len() < 20);
    assert!(
        app.text().contains("1000"),
        "row 1000 is visible after scrolling"
    );
    assert!(!app.text().starts_with('0'), "row 0 was removed");
}

#[test]
fn segmented_and_switch() {
    #[derive(Clone, Copy, PartialEq)]
    enum Size {
        S,
        L,
    }
    let size = signal(Size::S);
    let on = signal(false);
    let app = mount_test(move || {
        (
            Segmented::new(size, "Size")
                .option(Size::S, "Small")
                .option(Size::L, "Large"),
            Switch::new("Notifications", on),
        )
    });
    app.click("[role=radio]");
    assert!(size.get() == Size::S);
    let radios = app.find_all("[role=radio]");
    assert_eq!(radios.len(), 2);
    app.fire("input[role=switch]", "change", || {
        let mut e = Event::new();
        e.checked = true;
        e
    });
    assert!(on.get());
}

#[test]
fn theme_switch_sets_the_document_attribute() {
    let app = mount_test(|| ThemeSwitch);
    app.click("[role=radio]"); // the first option: Light
    assert_eq!(
        testing::document_attr("data-theme").as_deref(),
        Some("light")
    );
    assert_eq!(
        testing::storage_get("marteko-theme").as_deref(),
        Some("light")
    );
}
