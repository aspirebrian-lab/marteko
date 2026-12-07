//! Rules on the fields of a `type`, and `test` with `arrange`, `act`, `assert`.

use std::process::Command;

use blast_lang::analysis::analyze;

fn files(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(n, s)| (n.to_string(), s.to_string()))
        .collect()
}

fn error_in(list: &[(&str, &str)]) -> String {
    let files = files(list);
    let Err(e) = blast_lang::compile_files(&files) else {
        panic!("expected an error for:\n{}", files[0].1);
    };
    // An editor goes on after an error, and `blast test` checks the same, but
    // all must show the same one.
    assert_eq!(analyze(files.clone()).error.as_ref(), Some(&e));
    assert_eq!(blast_lang::compile_tests(&files).err().as_ref(), Some(&e));
    let text = format!("{} | {}", e.message, e.help.unwrap_or_default());
    assert!(!text.contains("__"), "an internal name is in: {text}");
    text
}

fn error(source: &str) -> String {
    error_in(&[("app.blast", source)])
}

/// Runs the tests of a program. Gives what they print, and the exit code.
fn run(name: &str, list: &[(&str, &str)]) -> (String, i32) {
    let files = files(list);
    assert_eq!(analyze(files.clone()).error, None);
    let compiled = blast_lang::compile_tests(&files)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .expect("there are tests");
    // A normal run does not have them.
    let normal = blast_lang::compile_files(&files).unwrap();
    assert!(!normal.contains("__test") && !normal.contains("__LINE"));

    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..").replace('\\', "/");
    let dir = std::env::temp_dir().join(format!("blast-checks-test-{name}"));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/main.rs"), &compiled.rust).unwrap();
    let mut manifest = String::from(
        "[package]\nname = \"blast-checks-test\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n[dependencies]\n",
    );
    if compiled.server || compiled.page {
        manifest.push_str(&format!("blast = {{ path = '{root}/blast' }}\n"));
    }
    if compiled.server {
        manifest.push_str(&format!("blast-server = {{ path = '{root}/blast-server' }}\n"));
    }
    std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
    let out = Command::new("cargo")
        .args(["run", "--quiet", "--offline", "--manifest-path"])
        .arg(dir.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .output()
        .expect("cargo");
    let messages = String::from_utf8_lossy(&out.stderr);
    assert!(!messages.contains("warning") && !messages.contains("error"), "{messages}");
    let said = String::from_utf8(out.stdout).unwrap().replace('\r', "");
    (said, out.status.code().unwrap())
}

/// A server with a type that has this field.
fn field(line: &str) -> String {
    format!(
        "server Shop\ntype Item\n    {line}\nanswer post \"/x\"\ninput: Item item\n    print \"hi\"\n"
    )
}

#[test]
fn rules_that_fit() {
    let rules = |line: &str| {
        let source = field(line);
        let rust = blast_lang::compile(&source, "app.blast")
            .unwrap_or_else(|e| panic!("{}", e.render("app.blast", &source)));
        let start = rust.find("rules: vec![").unwrap() + "rules: vec![".len();
        let end = start + rust[start..].find("] }").unwrap();
        rust[start..end].replace("::blast_server::Rule::", "")
    };
    assert_eq!(rules("Text name"), "");
    assert_eq!(
        rules("Text name is not empty, is at most 500 letters"),
        "MinSize(1), MaxSize(500)"
    );
    assert_eq!(
        rules("optional Number age is at least -18, is less than 1.5"),
        "AtLeast(-18.0), LessThan(1.5)"
    );
    assert_eq!(rules("Id number is at least 1, is at most 1"), "AtLeast(1.0), AtMost(1.0)");
    assert_eq!(rules("Decimal price is more than 0"), "MoreThan(0.0)");
    assert_eq!(rules("List of Text tags is at least 1 item"), "MinSize(1)");
    assert_eq!(
        rules("Text mail contains \"@\", starts with \"a\", ends with \"\\\"\""),
        "Contains(\"@\"), StartsWith(\"a\"), EndsWith(\"\\\"\")"
    );
}

#[test]
fn rules_that_do_not_fit() {
    let wrong = |line: &str| error(&field(line));
    assert!(wrong("Number age is not empty").contains("a Number is never empty"));
    assert!(wrong("Boolean ok is not empty").contains("a Boolean cannot have a rule"));
    assert!(wrong("Text name is at most 5").contains("write `is at most 5 letters`"));
    assert!(wrong("Text name is more than 5").contains("write `is at least 5 letters`"));
    assert!(wrong("List of Text tags is at most 5 letters").contains("write `is at most 5 items`"));
    assert!(wrong("Number age is at least 18 letters").contains("a Number has no letters"));
    assert!(wrong("Number age contains \"1\"").contains("`contains` is a rule for a Text"));
    assert!(wrong("Number age is at least 5, is less than 5").contains("nothing fits both"));
    assert!(wrong("Text name is not empty, is at most 0 letters").contains("nothing fits both"));
    // How they are written.
    assert!(wrong("Text name is empty").contains("not a rule for a field"));
    assert!(wrong("Text name is not empty,").contains("expected a rule here"));
    assert!(wrong("Text name is not empty, at most 5 letters").contains("expected a rule here"));
    assert!(wrong("Text name is not empty and is at most 5 letters").contains("with a comma between"));
    assert!(wrong("Text name is at most five letters").contains("expected a number here"));
    assert!(wrong("Text name is at most 1.5 letters").contains("expected a whole number"));
    assert!(wrong("Text name is more than 5 letters").contains("write `is at least 3 letters`"));
    assert!(wrong("Text name starts with 5").contains("expected a text here"));
    assert!(wrong("Text name starts with \"\"").contains("expected a text here"));
    // Where they can be.
    assert!(error("type Item\n    Text name is not empty\n").contains("only a server checks rules"));
    assert!(
        error("server Shop\nevent Paid\n    Text by is not empty\n").contains("a field of an event has no rules")
    );
}

/// A program with one test that looks like this.
fn test(text: &str) -> String {
    format!(
        "function half\ninput: Number n\nreturns: Number\ncan fail\n    if n is 0\n        fail \"zero\"\n    return n - 1\ntest \"one\"\n{text}"
    )
}

#[test]
fn how_a_test_is_written() {
    let wrong = |text: &str| error(&test(text));
    let act = "    act\n        Number x = 1\n";
    assert!(wrong("").contains("this test has no `act`"));
    assert!(wrong("    assert\n        1 is 1\n").contains("this test has no `act`"));
    assert!(wrong(act).contains("this test has no `assert`"));
    assert!(wrong("    Number x = 1\n").contains("not in `arrange`, `act` or `assert`"));
    assert!(wrong("    act Number x = 1\n").contains("stands on its own line"));
    assert!(wrong(&format!("{act}    arrange\n        Number y = 1\n")).contains("`arrange` comes before `act`"));
    assert!(wrong(&format!("{act}{act}")).contains("this test has `act` already"));
    assert!(wrong(&format!("{act}    assert\n")).contains("needs an indented block"));
    assert!(wrong(&format!("{act}    assert\n        Number y = 2\n")).contains("something that must be true"));
    assert!(wrong(&format!("{act}    assert\n        x\n")).contains("needs a yes/no question"));
    assert!(wrong(&format!("{act}    assert\n        x is \"a\"\n")).contains("cannot be compared"));
    assert!(wrong(&format!("{act}    assert\n        y is 1\n")).contains("`y`"));
    assert!(wrong("    act\n        Number x = 1\n        Number y = 1\n").contains("`act` does one thing"));
    assert!(wrong("    act\n        if 1 is 1\n            print 1\n").contains("`act` is the one thing"));
    assert!(wrong("returns: Number\n").contains("has no `returns:`"));
    assert!(wrong("can fail\n").contains("does not need `can fail`"));
    assert!(wrong("uses: Store store\n    act\n        Number x = 1\n    assert\n        x is 1\n").contains("only a server has services"));
    assert!(
        wrong(&format!("    arrange\n        return\n{act}    assert\n        x is 1\n"))
            .contains("goes on until its last check")
    );
    assert!(error("test \"{1}\"\n").contains("a plain text"));
    let good = format!("test \"one\"\n{act}    assert\n        x is 1\n");
    assert!(
        error_in(&[("a.blast", &good), ("b.blast", &good)])
            .contains("line 1 of a.blast has a test with this name already")
    );

    // What fails.
    let fails = "    assert\n        it fails\n";
    assert!(wrong(&format!("    act\n        Number x = half with 0\n{fails}")).contains("there is no `x`"));
    assert!(wrong(&format!("    arrange\n        List of Text l = empty list\n    act\n        add \"a\" to l\n{fails}")).contains("this cannot fail"));
    assert!(wrong("    act\n        half with 0\n    assert\n        it fails with 1\n").contains("Text"));
    assert!(
        wrong("    arrange\n        List of Number l = empty list\n        Number y = first of l\n            if nothing\n                print 1\n    act\n        Number x = 1\n    assert\n        x is 1\n")
            .contains("with `fail`")
    );
    // A service that nobody gives.
    let server = "server Shop\nanswer load \"/x\"\nreturns: Text\n    return \"a\"\n";
    let both = |block: &str| error_in(&[("app.blast", &format!("{server}{block}")), ("b.blast", "class Till\ninput: Number n\nkeep: n\n")]);
    assert!(both("test \"a\"\nuses: Till till\n    act\n        Number x = 1\n    assert\n        x is 1\n").contains("does not know who gives a Till"));
    assert!(both("action Pay\nuses: Till till\n    print 1\n").contains("does not know who gives a Till"));
}

/// Half a program, as it is while you type: no crash.
#[test]
fn half_typed() {
    let source = "server Shop\ntype Item\n    Text name is not empty, is at most 5 letters\n    Number price is at least -1\n\
        action Pay\ninput: Item item\ncan fail\n    fail \"no\"\n\
        answer post \"/x\"\ninput: Item item\ncan fail\n    run Pay with item\n\
        test \"paying\"\n    arrange\n        Item item = new Item with name \"a\", price 1\n    act\n        run Pay with item\n    assert\n        it fails with \"no\"\n        name of item is \"a\"\n\
        one for everyone: Real as Clock\ntest \"time\"\n    arrange\n        fake Clock clock\n            now gives 1\n            set fails with \"no\"\n    act\n        in clock set with 1\n    assert\n        it fails\n        set of clock ran with 1\n        now of clock never ran\n";
    let other = "contract Clock\nfunction now\nreturns: Number\nfunction set\ninput: Number n\ncan fail\n";
    let real = "class Real\nacts as: Clock\nfunction now\nreturns: Number\n    return 1\nfunction set\ninput: Number n\ncan fail\n    fail \"no\"\n";
    let files = |source: &str| files(&[("app.blast", source), ("b.blast", other), ("c.blast", real)]);
    assert_eq!(analyze(files(source)).error, None);
    for end in 0..source.len() {
        analyze(files(&source[..end]));
        // One letter is missing.
        analyze(files(&format!("{}{}", &source[..end], &source[end + 1..])));
    }
}

#[test]
fn a_program_with_tests() {
    let start = r#"print "a normal run"

function half
input: Number n
returns: Number
can fail
    if n is 0
        fail "zero has no half"
    Decimal exact = n / 2
    return round down of exact

// `test` is still a good name for something else
function test
returns: Number
    return 7

test "halves"
    arrange
        List of Number numbers = list 4, 6
        Number four = first of numbers
            if nothing
                fail "no numbers"
    act
        Number two = half with four
    assert
        two is 2
        two is less than four
        numbers contains 6
        two is 2 and four is 4
        half with two is 1
        test is 7

test "zero"
    act
        half with 0
    assert
        it fails
        it fails with "zero has no half"
"#;
    let book = r#"class Book
input: List of Text names
keep: names

function open
input: Text name
returns: Number
    add name to names
    return count of names

test "a wrong number"
    arrange
        Book book = new Book with names empty list
        Text name = "a"
    act
        Number size = in book open with name
    assert
        name is "a"
        size is 2

test "a wrong text"
    arrange
        Text one = "a"
        Text two = "b"
    act
        Text both = "{one}{two}"
    assert
        both is "{two}{one}"

test "fails in arrange"
    arrange
        Number n = half with 0
    act
        Number m = n
    assert
        m is 0

test "works, but should fail"
    act
        half with 2
    assert
        it fails with "no"

test "fails with something else"
    act
        half with 0
    assert
        it fails with "no"

test "breaks"
    arrange
        List of Text none = empty list
    act
        Number n = count of none
    assert
        none contains "x" or n is 1
"#;
    let (said, code) = run("program", &[("app.blast", start), ("book.blast", book)]);
    assert_eq!(
        said,
        r#"
  ok    halves
  ok    zero
  FAIL  a wrong number
        book.blast:19  size is 2
        found: 1
  FAIL  a wrong text
        book.blast:28  both is "{two}{one}"
        found: "ab"
        compared with: "ba"
  FAIL  fails in arrange
        book.blast:32  Number n = half with 0
        it failed with "zero has no half"
  FAIL  works, but should fail
        book.blast:42  it fails with "no"
        it did not fail
  FAIL  fails with something else
        book.blast:48  it fails with "no"
        it failed with "zero has no half"
  FAIL  breaks
        book.blast:56  none contains "x" or n is 1
        this is not true

  6 of 8 tests failed.
"#
    );
    assert_eq!(code, 3);
}

#[test]
fn a_server_with_tests() {
    let server = r#"server Shop
Number total = 5
one for everyone: Till with money 0
one per request: Basket with size 0

event Paid
    Number amount

action Pay
input: Number amount
uses: Till till, Basket basket
returns: Number
can fail
    if amount is 0
        fail "nothing to pay"
    set total to total + amount
    in basket grow
    announce new Paid with amount amount
    return in till put with amount

when announced Paid news
    print "paid {amount of news}"

function double
returns: Number
    return total * 2

answer post "/pay"
input: Number amount
returns: Number
can fail
    return run Pay with amount
"#;
    let classes = r#"class Till
input: Number money
keep: money

function put
input: Number amount
returns: Number
    set money to money + amount
    return money

function inside
returns: Number
    return money

class Basket
input: Number size
keep: size

function grow
    set size to size + 1

function many
returns: Number
    return size

// In the same request, so the action has the same basket
test "paying"
uses: Till till, Basket basket
    act
        Number now = run Pay with 3
    assert
        now is 3
        in till inside is 3
        in basket many is 1
        total is 8
        double is 16

test "everything is new again"
uses: Till till, Basket basket
    act
        announce new Paid with amount 9
    assert
        in till inside is 0
        in basket many is 0
        total is 5

test "paying nothing changes nothing"
uses: Till till
    arrange
        set total to 1
    act
        run Pay with 0
    assert
        it fails with "nothing to pay"
        in till inside is 0
        total is 1
"#;
    let (said, code) = run("server", &[("app.blast", server), ("classes.blast", classes)]);
    assert_eq!(
        said,
        "\npaid 3\n  ok    paying\npaid 9\n  ok    everything is new again\n  ok    paying nothing changes nothing\n\n  3 tests, all good.\n"
    );
    assert_eq!(code, 0);
}

#[test]
fn the_tests_of_the_example() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/api");
    let mut files: Vec<(String, String)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "blast"))
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(p).unwrap())
        })
        .collect();
    files.sort_by_key(|(name, _)| name != "api.blast");
    let list: Vec<(&str, &str)> = files.iter().map(|(n, s)| (n.as_str(), s.as_str())).collect();
    let (said, code) = run("example", &list);
    assert!(said.ends_with("5 tests, all good.\n"), "{said}");
    assert_eq!(code, 0);
}

/// The page itself needs a browser, but what it uses does not.
#[test]
fn a_page_with_tests() {
    let page = "page Home\nNumber n = 1\nshow\n    paragraph \"{n}\"\n";
    let other = "type Item\n    Text name\n\nfunction shout\ninput: Item item\nreturns: Text\n    return \"{name of item}!\"\n\ntest \"shouting\"\n    arrange\n        Item item = new Item with name \"a\"\n    act\n        Text loud = shout with item\n    assert\n        loud is \"a!\"\n";
    let (said, code) = run("page", &[("app.blast", page), ("items.blast", other)]);
    assert_eq!((said.as_str(), code), ("\n  ok    shouting\n\n  1 test, all good.\n", 0));
}

#[test]
fn what_an_editor_shows() {
    let source = "server Shop\ntype Item\n    // What it is called\n    Text name is not empty, is at most 5 letters\nanswer post \"/x\"\ninput: Item item\n    print name of item\ntest \"a\"\n    arrange\n        Number one = 1\n    act\n        Number two = one + 1\n    assert\n        two is one + 1\n";
    let seen = analyze(files(&[("app.blast", source)]));
    assert_eq!(seen.error, None);
    let name = seen.hover(0, 4, 10).unwrap();
    assert_eq!(name.code, "Text name is not empty, is at most 5 letters");
    assert_eq!(seen.hover(0, 14, 10).unwrap().code, "Number two");
    assert_eq!(seen.definition(0, 14, 17).unwrap().line, 10);
}

/// A shop that sends mail, in three ways.
const MAILS: &str = r#"contract MailSender

function send
input: Text address, Number size
can fail

function waiting
input: List of Text names
returns: Number

contract Clock

function now
returns: Number

"#;

const MAILING: &str = r#"class RealMail
acts as: MailSender

function send
input: Text address, Number size
can fail
    fail "a test never sends real mail"

function waiting
input: List of Text names
returns: Number
    return count of names

class RealClock
acts as: Clock

function now
returns: Number
    return 99

class Letters
uses: MailSender mail, Clock clock

function write
input: Text address
returns: Number
can fail
    Number size = in clock now
    in mail send with address, size
    return in mail waiting with list address, "b"
"#;

fn mailing(life: &str, clock: &str) -> String {
    format!(
        "server Shop\n{life}: RealMail as MailSender\n{clock}: RealClock as Clock\none for everyone: Letters\naction Order\ninput: Text address\nuses: Letters letters, MailSender mail\nreturns: Number\ncan fail\n    Number first = in letters write with address\n    in mail send with \"boss\", 1\n    return first\nanswer post \"/x\"\ninput: Text address\nreturns: Number\ncan fail\n    return run Order with address\n"
    )
}

#[test]
fn fakes() {
    let tests = r#"test "everything goes to the fake"
    arrange
        Number many = 2
        fake MailSender mail
            waiting gives many + 1
        fake Clock clock
            now gives 7
        Text address = "bo"
    act
        Number waiting = run Order with address
    assert
        waiting is 3
        send of mail ran 2 times
        send of mail ran with address, 7
        send of mail ran with "boss", 1
        waiting of mail ran with list "bo", "b"
        waiting of mail ran once
        now of clock ran 1 time

test "a fake can fail"
uses: MailSender same
    arrange
        fake MailSender mail
            send fails with "no internet"
    act
        run Order with "bo"
    assert
        it fails with "no internet"
        send of mail ran with "bo", 99
        waiting of mail never ran

test "without a fake it is the real one"
    act
        run Order with "bo"
    assert
        it fails with "a test never sends real mail"

test "the test itself can use it"
uses: MailSender same
    arrange
        fake MailSender mail
            waiting gives 5
        in same send with "a", 1
    act
        Number n = in mail waiting with list "a"
    assert
        n is 5
        send of mail ran once

test "says what ran"
uses: MailSender same
    arrange
        fake MailSender mail
        in same send with "a", 1
        in same send with "b", 2
    act
        in same send with "c", 3
    assert
        send of mail ran with "x", 3

test "says how often"
    arrange
        fake MailSender mail
    act
        in mail send with "c", 3
    assert
        send of mail never ran

test "nothing ran"
    arrange
        fake MailSender mail
    act
        Number n = 1
    assert
        send of mail ran with "x", 3

test "does not know"
    arrange
        fake MailSender mail
    act
        Number n = run Order with "bo"
    assert
        n is 1
"#;
    let server = format!("{}one per request: Other\n", mailing("one for everyone", "new every time"));
    let other = "class Other\nfunction one\nreturns: Number\n    return 1\n";
    let (said, code) = run(
        "fakes",
        &[("app.blast", &server), ("a.blast", MAILS), ("b.blast", MAILING), ("c.blast", tests), ("d.blast", other)],
    );
    assert_eq!(
        said,
        r#"
  ok    everything goes to the fake
  ok    a fake can fail
  ok    without a fake it is the real one
  ok    the test itself can use it
  FAIL  says what ran
        c.blast:59  send of mail ran with "x", 3
        it ran with:
          "a", 1
          "b", 2
          "c", 3
  FAIL  says how often
        c.blast:67  send of mail never ran
        it ran 1 time
  FAIL  nothing ran
        c.blast:75  send of mail ran with "x", 3
        it never ran
  FAIL  does not know
        c.blast:81  Number n = run Order with "bo"
        it stopped: `waiting` of the fake MailSender ran, and the test does not say what it gives; write `waiting gives ...` below `fake MailSender`

  4 of 8 tests failed.
"#
    );
    assert_eq!(code, 3);
}

/// A service that lives for one request is made later, but is the fake too.
#[test]
fn a_fake_per_request() {
    let server = "server Shop\none per request: RealClock as Clock\naction Tell\nuses: Clock clock\nreturns: Number\n    return in clock now\nanswer load \"/x\"\nreturns: Number\n    return run Tell\n";
    let rest = "class RealClock\nacts as: Clock\nfunction now\nreturns: Number\n    return 99\n\ntest \"fake\"\n    arrange\n        fake Clock clock\n            now gives 1\n    act\n        Number n = run Tell\n    assert\n        n is 1\n        now of clock ran once\n\ntest \"real\"\n    act\n        Number n = run Tell\n    assert\n        n is 99\n";
    let contract = "contract Clock\nfunction now\nreturns: Number\n";
    let (said, _) = run("fake-request", &[("app.blast", server), ("a.blast", contract), ("b.blast", rest)]);
    assert!(said.ends_with("2 tests, all good.\n"), "{said}");
}

#[test]
fn how_a_fake_is_written() {
    let server = mailing("one for everyone", "one for everyone");
    let with = |arrange: &str, assert: &str| {
        let test = format!(
            "test \"a\"\n    arrange\n{arrange}    act\n        Number n = 1\n    assert\n        n is 1\n{assert}"
        );
        error_in(&[("app.blast", &server), ("a.blast", MAILS), ("b.blast", MAILING), ("c.blast", &test)])
    };
    let wrong = |arrange: &str| with(arrange, "");
    assert!(wrong("        fake MailSender\n").contains("write `fake MailSender mailSender`"));
    assert!(wrong("        fake MailSendr mail\n").contains("did you mean `MailSender`?"));
    assert!(wrong("        fake RealMail mail\n").contains("write `fake MailSender mail`"));
    assert!(wrong("        fake Letters letters\n").contains("describe its functions in a `contract`"));
    assert!(wrong("        fake Clock a\n        fake Clock b\n").contains("has a fake Clock already"));
    assert!(wrong("        Number a = 1\n        fake Clock a\n").contains("`a` exists already"));
    assert!(wrong("        fake Clock a\n        Number a = 1\n").contains("is a service here already"));
    assert!(wrong("        if 1 is 1\n            fake Clock a\n").contains("stands directly in `arrange`"));
    let below = |line: &str| wrong(&format!("        fake MailSender mail\n            {line}\n"));
    assert!(below("waitin gives 1").contains("did you mean `waiting`?"));
    assert!(below("waiting gives \"a\"").contains("expected a Number"));
    assert!(below("waiting is 1").contains("write `waiting gives 3`"));
    assert!(below("waiting fails with \"a\"").contains("cannot fail"));
    assert!(below("send gives 1").contains("gives nothing back"));
    assert!(below("send fails").contains("expected `with`"));
    assert!(below("waiting gives 1\n            waiting gives 2").contains("above this line already"));
    let ran = |line: &str| with("        fake MailSender mail\n", &format!("        {line}\n"));
    assert!(ran("send of mial ran once").contains("did you mean `mail`?"));
    assert!(ran("send of n ran once").contains("`n` is not a fake"));
    assert!(ran("sent of mail ran once").contains("did you mean `send`?"));
    assert!(ran("send of mail ran").contains("write `ran once`"));
    assert!(ran("send of mail ran 2").contains("write `ran once`"));
    assert!(ran("send of mail ran \"a\" times").contains("expected a Number"));
    assert!(ran("send of mail ran with \"a\"").contains("its inputs are: Text address, Number size"));
    assert!(ran("send of mail ran with 1, 2").contains("expected a Text"));
    // Not in a test, and not on a server.
    assert!(error("function a\n    fake Clock c\n").contains("directly in `arrange`"));
    assert!(error(&test("    arrange\n        fake Clock c\n    act\n        Number n = 1\n    assert\n        n is 1\n")).contains("only a server has services to fake"));
}
