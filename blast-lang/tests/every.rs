//! `every 5 minutes` and `every day at 03:00`.

mod common;

use blast_lang::analysis::analyze;
use common::{Running, error, files};
use std::time::{Duration, Instant};

const END: &str = "answer load \"/x\"\nreturns: Number\n    return 1\n";

#[test]
fn every_rules() {
    let with = |line: &str| format!("server Shop\n{line}\n    print 1\n{END}");
    let compiled = |line: &str| {
        let rust = blast_lang::compile(&with(line), "app.blast").unwrap_or_else(|e| panic!("{line}: {e:?}"));
        let start = rust.find("::When::").unwrap() + 8;
        rust[start..start + rust[start..].find(',').unwrap()].to_string()
    };
    assert_eq!(compiled("every second"), "Every(1)");
    assert_eq!(compiled("every 5 minutes"), "Every(300)");
    assert_eq!(compiled("every 1 hour"), "Every(3600)");
    assert_eq!(compiled("every 2 days"), "Every(172800)");
    assert_eq!(compiled("every day"), "Every(86400)");
    assert_eq!(compiled("every day at 03:05"), "At(11100)");
    assert_eq!(compiled("every day at 0:00"), "At(0)");
    assert_eq!(compiled("every day at 23:59"), "At(86340)");

    let says = |line: &str, part: &str| {
        let said = error(&with(line));
        assert!(said.contains(part), "{line}: {said}");
    };
    says("every", "expected `second`, `minute`, `hour` or `day`");
    says("every 0 minutes", "expected a whole number from 1");
    says("every 5 minute", "expected `seconds`, `minutes`, `hours` or `days`");
    says("every minutes", "expected `second`, `minute`, `hour` or `day`");
    says("every week", "write it like `every 5 minutes`");
    says("every 5 minutes now", "unexpected words at the end");
    says("every hour at 03:00", "only `every day` can have a time");
    says("every 2 days at 03:00", "only `every day` can have a time");
    for time in ["24:00", "3", "03:60", "3:5", "03:00 sharp", "three", ""] {
        says(&format!("every day at {time}"), "expected a time here, from 00:00 to 23:59");
    }
    says("every hour\ninput: Text a", "`every`");
    says("every hour\nreturns: Number", "`every`");
    let no_server = error("every hour\n    print 1\n");
    assert!(no_server.contains("`every` belongs to a server"), "{no_server}");
    let empty = error(&format!("server Shop\nevery hour\n{END}"));
    assert!(empty.contains("this needs an indented block below it"), "{empty}");
    let value = error(&format!("server Shop\nevery hour\n    return 5\n{END}"));
    assert!(value.contains("nobody waits for what this block gives back"), "{value}");
    // A function can still have this name.
    assert!(blast_lang::compile("function every\ninput: Text text\n    print text\nevery with \"a\"\n", "app.blast").is_ok());
}

#[test]
fn it_runs_by_itself() {
    let start = "server Shop\nNumber ticks = 0\ntype Note\n    Id id\n    Text text\ndatabase ShopData\n    List of Note notes\n\
        event Ticked\n    Number ticks\n\
        action Fail\nuses: ShopData\ncan fail\n    add new Note with text \"never\" to notes\n    fail \"no\"\n\
        answer load \"/ticks\"\nreturns: Number\n    return ticks\n\
        answer load \"/notes\"\nuses: ShopData\nreturns: List of Note\n    return notes\n\
        answer listen \"/live\"\nsends: Number\n    when announced Ticked news\n        send ticks of news\n\
        every second\n    set ticks to ticks + 1\n    announce new Ticked with ticks ticks\n";
    // It fails every time after the first, and then nothing of it is stored.
    let more = "every second\nuses: ShopData\n    if notes has no items\n        add new Note with text \"first\" to notes\n        stop\n\
        \x20   add new Note with text \"gone\" to notes\n    run Fail\n\
        every day at 03:00\n    print \"night\"\n";
    let more = more.replace("        stop\n", "        return\n");
    let list = files(&[("app.blast", start), ("more.blast", &more)]);
    let server = Running::start("every", &list);
    let mut live = server.listen("/live");
    let first: i64 = live.next().parse().unwrap();
    let begin = Instant::now();
    assert_eq!(live.next(), (first + 1).to_string());
    assert_eq!(live.next(), (first + 2).to_string());
    assert!((1500..3000).contains(&begin.elapsed().as_millis()), "{:?}", begin.elapsed());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(server.ask("GET", "/ticks", ""), format!("200 {}", first + 2));
    let notes = server.ask("GET", "/notes", "");
    assert_eq!(notes, "200 [{\"id\":1,\"text\":\"first\"}]");
}

#[test]
fn half_typed() {
    let source = format!("server Shop\nevery day at 03:00\n    print 1\nevery 5 minutes\n    print 2\n{END}");
    assert_eq!(analyze(files(&[("app.blast", &source)])).error, None);
    for end in 0..source.len() {
        analyze(files(&[("app.blast", &source[..end])]));
        analyze(files(&[("app.blast", &format!("{}{}", &source[..end], &source[end + 1..]))]));
    }
}
