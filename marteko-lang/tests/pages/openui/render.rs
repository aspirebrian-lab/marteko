use marteko::testing::mount_test;

#[test]
fn renders_typed_parts_and_replaces_invalid_responses() {
    let app = mount_test(page::__marteko_app);
    assert!(app.html().contains("Tuesday &lt; Monday"));
    assert_eq!(app.count("li"), 2);

    for button in ["#unknown", "#wrong-type", "#cycle"] {
        app.click(button);
        let html = app.html();
        assert!(html.contains("This OpenUI response could not be displayed."));
        assert!(!html.contains("Do not show"));
        assert_eq!(app.count("li"), 0);
    }
}
