//! Pages: the rules the compiler checks, and a whole page running in the
//! test document of the BLAST framework.

use std::process::Command;

fn error(source: &str) -> String {
    match blast_lang::compile(source, "app.blast") {
        Ok(_) => panic!("expected an error for:\n{source}"),
        Err(e) => {
            // An editor goes on after an error, but must show the same one.
            let seen = blast_lang::analysis::analyze(vec![("app.blast".into(), source.into())]);
            assert_eq!(seen.error.as_ref(), Some(&e), "{source}");
            format!("{} | {}", e.message, e.help.unwrap_or_default())
        }
    }
}

fn page(show: &str) -> String {
    format!(
        "page Home\nText draft = \"\"\nNumber count = 0\nList of Text names = empty list\nshow\n{show}"
    )
}

#[test]
fn page_rules() {
    assert!(error("show\n    title \"x\"").contains("`show` belongs to a page"));
    assert!(error("page Home\nNumber n = 1").contains("has no `show` block"));
    assert!(
        error("page Home\nprint 1\nshow\n    title \"x\"").contains("only keeps values at the top")
    );
    assert!(error(&page("    heding \"x\"")).contains("did you mean `heading`?"));
    assert!(
        error(&page("    when clicked\n        stop"))
            .contains("belongs to something on the screen")
    );
    assert!(
        error(&page(
            "    button \"x\"\n        when clikced\n            stop"
        ))
        .contains("did you mean `when clicked`?")
    );
    assert!(
        error(&page(
            "    button \"x\"\n        when sent\n            stop"
        ))
        .contains("only a `form` can be sent")
    );
    assert!(
        error(&page("    button \"x\" with style primery")).contains("did you mean `primary`?")
    );
    assert!(
        error(&page("    title \"x\" with style primary")).contains("`with style` is for buttons")
    );
    assert!(error(&page("    input count")).contains("an input needs a Text that the page keeps"));
    assert!(error(&page("    paragraph names")).contains("cannot be shown as a whole"));
    assert!(
        error(&page("    title \"x\"\n        disabled when count is 0"))
            .contains("only a button or an input")
    );
    assert!(
        error(&page(
            "    button \"x\"\n        when clicked\n            reload names"
        ))
        .contains("was not made with `load`")
    );
    assert!(error("Number n = 1 + \"a\"").contains("`+` works on numbers"));
    assert!(error("List of Text t = load \"/x\"").contains("only a server and a page can use"));
    assert!(error("post \"x\" to \"/x\"").contains("`post` is for pages"));
    assert!(
        error("Number n = 1\nif n is 1\n    stop\n    if it works\n        stop")
            .contains("does not belong")
    );
    assert!(
        error(&page("    title \"x\" with class \"a b\" when count is 0"))
            .contains("one class at a time")
    );
    assert!(
        error(&page("    title \"x\" with title \"y\" when count is 0"))
            .contains("only `with class` can have `when`")
    );
    assert!(
        error(&page("    title \"x\" with class \"a\" when count")).contains("yes/no question")
    );
    // Inside `for each`, the item cannot be changed by a `when` block.
    let e = error(&page(
        "    for each Text name in names\n        button name\n            when clicked\n                set name to \"x\"",
    ));
    assert!(e.contains("cannot be changed here"), "{e}");
}

#[test]
fn optional_fields_and_listening() {
    let event =
        "type Message\n    Text text\ntype Event\n    Text type\n    optional Message message\n";
    let listen = |body: &str| {
        format!(
            "{event}page Home\nlisten to \"/api/events\" with Event event\n{body}\nshow\n    title \"x\""
        )
    };
    // An optional field must be stored with `if nothing` before it is used.
    assert!(error(&listen("    print text of message of event")).contains("optional"));
    assert!(
        error(&listen("    Message m = message of event"))
            .contains("optional, so it can be missing, and that is not handled")
    );
    assert!(
        error(&listen(
            "    Message m = message of event\n        if nothing\n            print 1"
        ))
        .contains("would have no value")
    );
    assert!(blast_lang::compile(&listen("    Message m = message of event\n        if nothing\n            stop\n    print text of m"), "app.blast").is_ok());
    // `new` can leave an optional field out, or fill it.
    assert!(blast_lang::compile(&format!("{event}Event e = new Event with type \"x\"\nMessage m = new Message with text \"hi\"\nEvent f = new Event with type \"y\", message m"), "t.blast").is_ok());
    // Where `listen to` may be.
    assert!(
        error(&format!("{event}listen to \"/e\" with Event e\n    stop"))
            .contains("`listen to` is for pages")
    );
    assert!(error(&listen("    stop").replace("show\n", "show\n    button \"x\"\n        when clicked\n            listen to \"/e\" with Event e\n                stop\n")).contains("cannot be inside another block"));
    // BLAST words cannot be names.
    assert!(error("Number new = 1").contains("`new` is a BLAST word"));
}

#[test]
fn numbers_can_be_counted() {
    let rust = blast_lang::compile("Number n = 2 + 3 * 4 - -1\nprint n", "t.blast").unwrap();
    assert!(rust.contains("((2i64 + (3i64 * 4i64)) - -1i64)"), "{rust}");
}

/// Compiles `pages/chat.blast`, builds it with the real framework and runs
/// `pages/chat_test.rs` against it: clicks, typing, server answers.
#[test]
fn a_page_runs() {
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(here.join("tests/pages/chat.blast")).unwrap();
    let rust = blast_lang::compile(&source, "chat.blast")
        .unwrap_or_else(|e| panic!("{}", e.render("chat.blast", &source)));
    let root = here.parent().unwrap();
    let dir = root.join("target").join("page-test");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"page\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nblast = {{ path = '{}' }}\n\n[workspace]\n",
            root.join("blast").display()
        ),
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), rust).unwrap();
    std::fs::copy(
        here.join("tests/pages/chat_test.rs"),
        dir.join("tests/chat.rs"),
    )
    .unwrap();
    let out = Command::new(env!("CARGO"))
        .args(["test", "--quiet"])
        .current_dir(&dir)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn types_for_any_type_are_not_on_pages_yet() {
    let page = "page Home\ntype Box of Item\n    Item value\nNumber n = 1\nshow\n    paragraph \"hi\"\n";
    let e = blast_lang::compile(page, "app.blast").unwrap_err();
    assert!(e.message.contains("not yet in an app with a page"), "{e:?}");
}
