use marteko::testing::mount_test;

#[test]
fn each_part_calls_its_own_handler() {
    let app = mount_test(page::__marteko_app);
    app.click("#pen-3");
    assert_eq!(app.text_of("p"), "3, 0");
    app.click("#pen-8");
    assert_eq!(app.text_of("p"), "3, 8");
    app.click("#pen-9");
    assert_eq!(app.text_of("p"), "3, 8");
}
