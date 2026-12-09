//! Pages: the rules the compiler checks, and a whole page running in the
//! test document of the Marteko framework.

use std::process::Command;

fn error(source: &str) -> String {
    match marteko_lang::compile(source, "app.mko") {
        Ok(_) => panic!("expected an error for:\n{source}"),
        Err(e) => {
            // An editor goes on after an error, but must show the same one.
            let seen = marteko_lang::analysis::analyze(vec![("app.mko".into(), source.into())]);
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
    assert!(marteko_lang::compile(&listen("    Message m = message of event\n        if nothing\n            stop\n    print text of m"), "app.mko").is_ok());
    // `new` can leave an optional field out, or fill it.
    assert!(marteko_lang::compile(&format!("{event}Event e = new Event with type \"x\"\nMessage m = new Message with text \"hi\"\nEvent f = new Event with type \"y\", message m"), "t.mko").is_ok());
    // Where `listen to` may be.
    assert!(
        error(&format!("{event}listen to \"/e\" with Event e\n    stop"))
            .contains("`listen to` is for pages")
    );
    assert!(error(&listen("    stop").replace("show\n", "show\n    button \"x\"\n        when clicked\n            listen to \"/e\" with Event e\n                stop\n")).contains("cannot be inside another block"));
    // Marteko words cannot be names.
    assert!(error("Number new = 1").contains("`new` is a Marteko word"));
}

#[test]
fn numbers_can_be_counted() {
    let rust = marteko_lang::compile("Number n = 2 + 3 * 4 - -1\nprint n", "t.mko").unwrap();
    assert!(rust.contains("((2i64 + (3i64 * 4i64)) - -1i64)"), "{rust}");
}

/// Compiles these files, builds them with the real framework and runs `test` against it.
fn runs(name: &str, files: &[&str], test: &str) {
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let pages = here.join("tests/pages");
    let files: Vec<(String, String)> =
        files.iter().map(|f| (f.to_string(), std::fs::read_to_string(pages.join(f)).unwrap())).collect();
    let rust = marteko_lang::compile_files(&files).unwrap_or_else(|e| {
        let file = e.file.clone().unwrap_or_else(|| files[0].0.clone());
        let (_, source) = files.iter().find(|(name, _)| *name == file).unwrap();
        panic!("{}", e.render(&file, source))
    });
    let root = here.parent().unwrap();
    let dir = root.join("target").join(format!("page-test-{name}"));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("tests")).unwrap();
    let manifest = format!(
        "[package]\nname = \"page\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nmarteko = {{ path = '{}' }}\n\n[workspace]\n",
        root.join("marteko").display()
    );
    std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
    std::fs::write(dir.join("src/lib.rs"), rust).unwrap();
    std::fs::copy(pages.join(test), dir.join("tests/page.rs")).unwrap();
    let out = Command::new(env!("CARGO"))
        .args(["test", "--quiet"])
        .env("RUSTFLAGS", "-D warnings")
        .current_dir(&dir)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

/// Clicks, typing, server answers.
#[test]
fn a_page_runs() {
    runs("chat", &["chat.mko"], "chat_test.rs");
}

#[test]
fn charts_follow_the_pages_list() {
    runs("charts", &["charts.mko"], "charts_test.rs");
}

#[test]
fn openui_renders_only_registered_parts_with_typed_inputs() {
    runs("openui", &["openui/home.mko", "openui/summary.mko"], "openui/render.rs");
}

#[test]
fn links_to_pages_with_inputs() {
    runs("routes", &["routes/home.mko", "routes/pen.mko", "routes/fixed.mko"], "routes_test.rs");
}

#[test]
fn parts_send_values_to_their_view() {
    runs("events", &["events/home.mko", "events/picker.mko"], "events_test.rs");
}

#[test]
fn reload_schema_checks_nested_types_and_ignores_declaration_order() {
    let before = "type Pen\n    Number id\n    Text colour\npage Home\nText draft = \"\"\nList of Pen pens = empty list\nshow\n    paragraph draft";
    let reordered = before
        .replace("    Number id\n    Text colour", "    Text colour\n    Number id")
        .replace("Text draft = \"\"\nList of Pen pens = empty list", "List of Pen pens = empty list\nText draft = \"\"");
    let changed = before.replace("Number id", "Decimal id");
    let schema = |source| marteko_lang::compile(source, "app.mko").unwrap();
    let compatible = "page Home:draft:Text;pens:list(Pen(colour:Text,id:Number))";
    assert!(schema(before).contains(compatible));
    assert!(schema(&reordered).contains(compatible));
    assert!(schema(&changed).contains("page Home:draft:Text;pens:list(Pen(colour:Text,id:Decimal))"));
}

#[test]
fn part_event_diagnostics() {
    let part = "part Picker\nsends: Number chosen\nshow\n    button \"Pick\"\n        when clicked\n            send 3 to chosen";
    let home = "page Home\nshow\n    use Picker";
    let wrong = part.replace("send 3", "send \"three\"");
    assert!(app_error(&[home, &wrong]).contains("Number"));
    let unknown = part.replace("to chosen", "to unknown");
    assert!(app_error(&[home, &unknown]).contains("does not send `unknown`"));
    let wrong = format!("{home}\n        when chosen Text value\n            stop");
    assert!(app_error(&[&wrong, part]).contains("event `chosen` sends Number"));
    let unknown = format!("{home}\n        when unknown Number value\n            stop");
    assert!(app_error(&[&unknown, part]).contains("does not send `unknown`"));
}

#[test]
fn page_route_diagnostics() {
    let page = "page Pen at \"/pens/{id}\"\ninput: Number id\nshow\n    paragraph id";
    let home = "page Home\nshow\n    link \"Pen\" to Pen";
    assert!(app_error(&[home, page]).contains("needs `with id"));
    let wrong = format!("{home} with id \"3\"");
    assert!(app_error(&[&wrong, page]).contains("Number"));
    let wrong = page.replace("Number id", "Text id");
    assert!(app_error(&[home, &wrong]).contains("a page address input must be a Number"));
    let duplicate = page.replace("page Pen", "page Other").replace("{id}", "{other}").replace(" id", " other");
    assert!(app_error(&[home, page, &duplicate]).contains("same pattern"));
    let change = format!("{page}\n    button \"Change\"\n        when clicked\n            set id to 4");
    assert!(app_error(&[&format!("{home} with id 3"), &change]).contains("comes from the page address"));
}

#[test]
fn charts_require_numeric_fields() {
    let source = "type Sample\n    Text name\n    Number x\npage Home\nList of Sample samples = empty list\nshow\n";
    let bad_series = format!("{source}    bar chart of samples\n        across name\n        bar \"Series\" with name");
    let bad_axis = format!("{source}    line chart of samples\n        across name\n        line \"Series\" with x");
    assert!(error(&bad_series).contains("chart series need a Number or Decimal"));
    assert!(error(&bad_axis).contains("`across` field needs Number or Decimal"));
}

#[test]
fn more_pages_and_parts_run() {
    let files = ["home", "lists", "missing", "parts", "found", "menu"].map(|f| format!("site/{f}.mko"));
    runs("site", &files.each_ref().map(|f| f.as_str()), "site_test.rs");
}

/// The error of an app with these files. The first is `home.mko`, then `a.mko` and `b.mko`.
fn app_error(files: &[&str]) -> String {
    let names = ["home.mko", "a.mko", "b.mko"];
    let files: Vec<_> = names.iter().zip(files).map(|(n, text)| (n.to_string(), text.to_string())).collect();
    match marteko_lang::compile_files(&files) {
        Ok(_) => panic!("expected an error for:\n{files:?}"),
        Err(e) => {
            let seen = marteko_lang::analysis::analyze(files);
            assert_eq!(seen.error.as_ref(), Some(&e));
            format!("{}:{}:{} {} | {}", e.file.unwrap_or_default(), e.line, e.col, e.message, e.help.unwrap_or_default())
        }
    }
}

#[test]
fn rules_for_more_pages() {
    let home = "page Home at \"/\"\nshow\n    title \"x\"\n    link \"next\" to ";
    let check = |files: &[&str], wanted: &str| {
        let e = app_error(files);
        assert!(e.contains(wanted), "{e}");
    };
    let lists = "page Lists at \"/lists\"\nshow\n    title \"x\"";

    check(&[&format!("{home}List"), lists], "home.mko:4:20 there is no page List | did you mean `Lists`?");
    check(&[&format!("{home}Home with href \"/\"\n    button \"x\" to Home")], "only a `link` can go to a page");
    check(&[&format!("{home}Menu"), "part Menu\nshow\n    title \"x\""], "Menu is a part, not a page");
    check(&[&format!("{home}Home"), "page Home at \"/b\"\nshow\n    title \"x\""], "a.mko:1:6 home.mko is called Home already");
    check(&[&format!("{home}Home"), "page Two\nshow\n    title \"x\""], "home.mko is at `/` already");
    check(&[lists], "no page is at `/`");
    for (address, wanted) in [
        ("docs", "starts with `/`"),
        ("/docs/", "too many"),
        ("/a b", "letters, digits"),
        ("/api/x", "goes to your server"),
        ("/\\{id\\}", "letters, digits"),
        ("/{id}", "needs an `input: Number id`"),
        ("/pens/pen-{id}", "must be a whole part"),
    ] {
        let page = lists.replace("/lists", address);
        check(&[&format!("{home}Home"), &page], wanted);
    }
    check(&["print 1", lists], "a.mko:1:6 pages and parts belong in an app");
    check(&[&format!("{home}Home"), "page Two at \"/two\""], "page Two has no `show` block");
    check(&[&format!("{home}Home"), "page Two at \"/two\"\npart Menu\nshow\n    title \"x\""], "one page or one part");
    check(&[&format!("{home}Home"), "about \"x\""], "`about` is for pages");
    check(&[&format!("{home}Home"), "print 1"], "only one file can contain code");
}

#[test]
fn rules_for_parts() {
    let app = |show: &str, part: &str| app_error(&[&format!("page Home\nText draft = \"\"\nshow\n    {show}"), part]);
    let part = "part Example with Text name, Number size\nshow\n    text \"{name} {size}\"";

    assert!(app("use Exampel", part).contains("there is no part Exampel | did you mean `Example`?"));
    assert!(app("use Home", part).contains("Home is a page, not a part"));
    assert!(app("use Example with name \"a\"", part).contains("part Example also needs `size`"));
    assert!(app("use Example with nam \"a\"", part).contains("part Example does not get `nam` | did you mean `name`?"));
    assert!(app("use Example with name \"a\", name \"b\"", part).contains("`name` is given twice"));
    assert!(app("use Example with name 3, size 3", part).contains("home.mko:4:27"));
    assert!(app("use Example with name \"a\", size 3\n        text \"x\"", part).contains("only a `when` event handler"));
    // What a part gets follows whoever uses it, so it cannot change in the part.
    let change = |line: &str| app("use Example with name \"a\", size 3", &format!("{part}\n    {line}"));
    assert!(change("button \"x\"\n        when clicked\n            set name to \"b\"").contains("a.mko:6:17 `name` is given to this part"));
    assert!(change("input name").contains("`name` is given to this part"));
    // What belongs to the page is not there in a part.
    assert!(change("text draft").contains("`draft`"));
    let itself = app("use Loop", "part Loop\nshow\n    section\n        use Loop");
    assert!(itself.contains("part Loop shows itself, so it never ends"), "{itself}");
}

#[test]
fn examples_are_checked() {
    let page = |below: &str| format!("page Home\nshow\n    title \"x\"\n{below}");
    let wrong = app_error(&[&page("    code\n\n        Number n = 1\n        prnt n\n    text \"b\"")]);
    assert!(wrong.contains("home.mko:7:9 this example does not work") && wrong.contains("`print`"), "{wrong}");
    // Files next to each other are one program.
    let files = "    code with file \"start.mko\"\n        print twice with 2\n    code with file \"twice.mko\"\n        function twice\n        input: Number n\n        returns: Number\n            return n * 2";
    marteko_lang::compile(&page(files), "home.mko").unwrap();
    let wrong = app_error(&[&page(&files.replace("n * 2", "n * \"a\""))]);
    assert!(wrong.contains("home.mko:10:"), "{wrong}");
    let twice = app_error(&[&page(&files.replace("start.mko", "twice.mko"))]);
    assert!(twice.contains("there is a twice.mko next to this one already"), "{twice}");
    assert!(app_error(&[&page("    code with file \"a.sh\"\n        ls")]).contains("an example is Marteko"));
    // Without something below it, it is the piece of text that it always was.
    marteko_lang::compile(&page("    code \"marteko dev\""), "home.mko").unwrap();
}

#[test]
fn an_editor_knows_pages_and_parts() {
    let files = [
        ("home.mko", "page Home\nText draft = \"\"\nshow\n    use Example with name draft\n    link \"x\" to Home"),
        ("a.mko", "part Example with Text name\nText draft = \"b\"\nshow\n    text \"{name} {draft}\""),
    ];
    let seen = marteko_lang::analysis::analyze(files.map(|(n, t)| (n.to_string(), t.to_string())).to_vec());
    assert_eq!(seen.error, None);
    let at = |file, line, col| seen.definition(file, line, col).map(|p| (p.file, p.line, p.col));
    assert_eq!(at(0, 4, 10), Some((1, 1, 6))); // Example
    assert_eq!(at(0, 4, 23), Some((1, 1, 24))); // name
    assert_eq!(at(0, 4, 28), Some((0, 2, 6))); // draft of the page
    assert_eq!(at(0, 5, 18), Some((0, 1, 6))); // Home
    assert_eq!(at(1, 4, 19), Some((1, 2, 6))); // draft of the part
    assert_eq!(seen.hover(1, 4, 12).map(|h| (h.code, h.note)), Some(("Text name".into(), "given to the part".into())));
}

#[test]
fn types_for_any_type_are_not_on_pages_yet() {
    let page = "page Home\ntype Box of Item\n    Item value\nNumber n = 1\nshow\n    paragraph \"hi\"\n";
    let e = marteko_lang::compile(page, "app.mko").unwrap_err();
    assert!(e.message.contains("not yet in an app with a page"), "{e:?}");
}

/// The site explains the language, so its examples must be right.
#[test]
fn the_site_is_right() {
    let site = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../website");
    let mut files = Vec::new();
    for folder in ["pages", "parts"] {
        for file in std::fs::read_dir(site.join(folder)).unwrap() {
            let file = file.unwrap().path();
            let name = format!("{folder}/{}", file.file_name().unwrap().to_str().unwrap());
            files.push((name, std::fs::read_to_string(file).unwrap()));
        }
    }
    files.sort_by_key(|(name, _)| (name != "pages/home.mko", name.clone()));

    let result = marteko_lang::compile_files(&files);

    if let Err(e) = result {
        let file = e.file.clone().unwrap();
        let (_, source) = files.iter().find(|(name, _)| *name == file).unwrap();
        panic!("{}", e.render(&file, source));
    }
    // Everything in the menu can also be found with the search field.
    let (_, menu) = files.iter().find(|(name, _)| name == "parts/menu.mko").unwrap();
    for (name, source) in &files {
        let address = source.lines().next().unwrap().split('"').nth(1).filter(|a| !["/", "/404"].contains(a));
        if let Some(address) = address {
            assert!(menu.contains(&format!("address \"{address}\"")), "{name} is not in the menu");
        }
    }
}
