use marteko::testing::mount_test;

#[test]
fn plots_and_exact_values_follow_the_list() {
    let app = mount_test(page::__marteko_app);
    assert_eq!(app.count("figure.mk-chart"), 2);
    assert_eq!(app.count("circle"), 1);
    assert_eq!(app.count("rect"), 2);
    assert!(app.html().contains(">9007199254740993</td>"));

    app.click("button");
    assert_eq!(app.count("figure.mk-chart"), 2);
    assert_eq!(app.count("circle"), 2);
    assert_eq!(app.count("rect"), 4);
    assert!(app.html().contains(">Two</th>"));
    assert!(app.html().contains(">3.5</td>"));
    assert!(!app.html().contains("NaN"));
}
