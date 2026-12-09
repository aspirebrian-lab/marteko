//! `database`: the rules the compiler checks, and lists that stay.

mod common;

use marteko_lang::analysis::analyze;
use common::{Running, error, error_in, files, run};

const TYPES: &str = "type Message\n    Text text\n    Id id\n    Id channel_id\n";
const DATA: &str = "database ChatData\n    List of Message messages\n";

/// A server with a database, and more below it.
fn server(text: &str) -> String {
    format!("server Chat\n{TYPES}{DATA}{text}")
}

/// An answer that uses the database.
fn answer(body: &str) -> String {
    server(&format!("answer post \"/x\"\nuses: ChatData\n{body}"))
}

fn rust(source: &str) -> String {
    marteko_lang::compile(source, "app.mko")
        .unwrap_or_else(|e| panic!("{}", e.render("app.mko", source)))
}

/// Every question to the database in the Rust code, without the long names.
fn questions(source: &str) -> Vec<String> {
    let rust = rust(source);
    let start = rust.find("answer0").unwrap();
    let found = rust[start..].split("const { &").skip(1).map(|q| q[..q.find(" }").unwrap()].to_string());
    found.map(|q| q.replace("__ask::", "").replace("Side::", "").replace("ColumnKind::", "")).collect()
}

#[test]
fn database_rules() {
    let with = |data: &str| {
        error(&format!("server Chat\n{TYPES}{data}answer post \"/x\"\n    print \"hi\"\n"))
    };
    assert!(with("database ChatData\n").contains("database ChatData keeps nothing"));
    assert!(with("database ChatData\n    Message message\n").contains("write `List of Message message`"));
    assert!(with("database ChatData\n    List of Text names\n").contains("lists of your own `type`"));
    assert!(with("database ChatData\n    List of Mesage messages\n").contains("did you mean `Message`?"));
    assert!(with("database Message\n    List of Message messages\n").contains("`Message` exists already"));
    let twice = "database ChatData\n    List of Message messages\n    List of Message Messages\n";
    assert!(with(twice).contains("name"));
    let twice = "database ChatData\n    List of Message all_ok\n    List of Message all_OK\n";
    assert!(with(twice).contains("no difference between small and capital"));
    assert!(with(&format!("{DATA}database More\n    List of Message others\n")).contains("a server has one database"));
    let no_id = "type Note\n    Text text\ndatabase Notes\n    List of Note notes\n";
    assert!(with(no_id).contains("add `Id id` below `type Note`"));
    let number = "type Note\n    Number id\ndatabase Notes\n    List of Note notes\n";
    assert!(with(number).contains("a database needs an Id"));
    let choice = "choice Color\n    Red\n    Blue\ntype Note\n    Id id\n    Color color\ndatabase Notes\n    List of Note notes\n";
    assert!(with(choice).contains("because it holds a Color"));
    assert!(error(&format!("{TYPES}{DATA}print \"hi\"\n")).contains("only a server has a database"));
}

/// When an answer only gives back what it stored, that goes to the database once.
#[test]
fn the_last_thing_an_answer_does() {
    let at_once = |body: &str| rust(&answer(body)).contains(".add_last(");
    let new = "    Message made = new Message with text \"a\", channel_id 1
";
    let returns = |after: &str| {
        let what = if after.contains("id of") { "Id" } else { "Message" };
        rust(&answer(&format!("returns: {what}
{new}    add made to messages
{after}"))).contains(".add_last(")
    };

    assert!(at_once(&format!("{new}    add made to messages
")));
    assert!(returns("    return made
") && returns("    return id of made
"));

    // There is more to do after it, or it is not always the last.
    assert!(!at_once(&format!("{new}    add made to messages
    print \"hi\"
")));
    assert!(!at_once(&format!("{new}    add made, made to messages
")));
    assert!(!at_once("    repeat 2 times
        add new Message with text \"a\", channel_id 1 to messages
"));
    let all = "returns: List of Message
    add new Message with text \"a\", channel_id 1 to messages
    return messages
";
    assert!(!at_once(all));
}

#[test]
fn using_it_rules() {
    let uses = |line: &str| error(&server(&format!("answer post \"/x\"\n{line}\n    print \"hi\"\n")));
    assert!(uses("uses: ChatDat").contains("did you mean `ChatData`?"));
    assert!(uses("uses: ChatData data").contains("write `uses: ChatData`"));
    assert!(uses("uses: ChatData, ChatData").contains("here twice"));
    assert!(uses("uses: ChatData\ninput: Text messages").contains("is a list of the database here already"));

    let body = |line: &str| error(&answer(&format!("    {line}\n")));
    assert!(body("set messages to empty list").contains("changes with `add`, `remove` and `update`"));
    assert!(body("Text messages = \"a\"").contains("is a list of the database here already"));
    assert!(body("print next id of messages").contains("the database gives every item its id"));
    assert!(body("add \"a\" to messages").contains("Message"));
    assert!(body("add new Message with text \"a\" to messages").contains("needs a value for: channel_id"));
    assert!(body("print count of messages where txt is \"a\"").contains("did you mean `text`?"));
    assert!(body("print count of messages where text is 5").contains("cannot be compared"));
    assert!(body("print any in mesages where text is \"a\"").contains("did you mean `messages`?"));
    assert!(body("Message last = last of messages").contains("if nothing"));
    assert!(body("List of Message found =\n        from messages\n        sort by text, newest first").contains("a to z"));
    assert!(body("ChatData data = messages").contains("ChatData is the database"));

    let without = server("answer post \"/x\"\n    print count of messages\n");
    assert!(error(&without).contains("add `uses: ChatData` below the first line of this answer"));
    let function = server("function size\nreturns: Number\n    return count of messages\nanswer post \"/x\"\n    print size\n");
    assert!(error(&function).contains("a function cannot use that"));
    let own = server("function size\nuses: ChatData\nreturns: Number\n    return 1\nanswer post \"/x\"\n    print size\n");
    assert!(error(&own).contains("a function has no services of its own"));
    // Only what is in a database can be made without an id.
    let other = server("type Note\n    Id id\nanswer post \"/x\"\n    print id of new Note\n");
    assert!(error(&other).contains("needs a value for: id"));

    let class = |class: &str| {
        let start = server("one for everyone: Store\nanswer post \"/x\"\n    print \"hi\"\n");
        error_in(&[("app.mko", &start), ("store.mko", class)])
    };
    assert!(
        class("class Store\nfunction size\nreturns: Number\n    return count of messages\n")
            .contains("add `uses: ChatData` below `class Store`")
    );
    assert!(
        class("class Store\nuses: ChatData\ninput: Number messages\nkeep: messages\nfunction size\nreturns: Number\n    return 1\n")
            .contains("is a list of the database here already")
    );
    assert!(
        class("class Store\nuses: Other\nfunction size\nreturns: Number\n    return 1\nclass Other\nfunction a\n    print \"a\"\n")
            .contains("write `uses: Other other`")
    );
    let new = server("answer post \"/x\"\n    Store store = new Store\n");
    let store = "class Store\nuses: ChatData\nfunction size\nreturns: Number\n    return count of messages\n";
    assert!(error_in(&[("app.mko", &new), ("store.mko", store)]).contains("so Marteko makes it for you"));
}

#[test]
fn what_the_database_does() {
    let query = |steps: &str| {
        let source = answer(&format!(
            "input: Id channel
    Number size = 3
    List of Message found =
        from messages
{steps}    print count of found
"
        ));
        let found = questions(&source);
        assert_eq!(found.len(), 1, "{found:?}");
        let all = found[0].strip_prefix("Question { ").unwrap();
        all.strip_suffix(", ..Question::new(What::Items, &__TABLES[0])").unwrap().to_string()
    };
    const CHANNEL: &str = r#"Test::Compare(Compare::Is, Field("channel_id"), Given, Whole)"#;
    assert_eq!(query("        where channel_id is channel
"), format!("tests: &[{CHANNEL}]"));
    assert_eq!(
        query("        where channel_id is channel and text contains \"a\"
        where text is not empty
        sort by id, newest first
        skip 5
        take size
"),
        format!(
            "tests: &[{CHANNEL}, {}, {}], {}",
            r#"Test::Compare(Compare::Contains, Field("text"), Given, Text)"#,
            r#"Test::Compare(Compare::IsNot, Field("text"), Empty, Text)"#,
            r#"sort: Some(("id", true)), most: Most::Given, skip: true"#,
        )
    );
    assert_eq!(query("        sort by text, z to a
"), r#"sort: Some(("text", true))"#);
    // Rust does the rest, with as few items as possible.
    assert_eq!(
        query("        where channel_id is channel and text ends with \"a\"
        take 5
"),
        format!("tests: &[{CHANNEL}]")
    );
    assert_eq!(query("        take 5
        where channel_id is 1
"), "most: Most::Given");

    // The database gets an index for what the program searches by.
    let indexes = |line: &str| {
        let rust = rust(&answer(&format!("    Id channel = 1\n    print {line}\n")));
        let start = rust.find("indexes: ").unwrap();
        rust[start..start + rust[start..].find('\n').unwrap()].to_string()
    };
    assert_eq!(indexes("count of messages where channel_id is channel"), "indexes: &[&[\"channel_id\"]],");
    assert_eq!(
        indexes("any in messages where text is \"a\" and channel_id is channel"),
        "indexes: &[&[\"channel_id\", \"text\"]],"
    );
    assert_eq!(indexes("any in messages where id is channel"), "indexes: &[],");
    assert_eq!(indexes("any in messages where channel_id is more than channel"), "indexes: &[],");
}

/// Asks the same of an ordinary list and of the database.
#[test]
fn a_stored_list_is_like_any_other() {
    let types = "type Place\n    Text street\n    optional Number floor\n\
        type Item\n    Text name\n    Number amount\n    Decimal price\n    Id id\n    Boolean sold\n\
        \x20   optional Text note\n    List of Text tags\n    Place place\n    optional Place old\n    Id type\n";
    let data = "database ShopData\n    List of Item items\n    List of Item others\n";
    let start = format!("server Shop\n{types}{data}answer post \"/x\"\n    print \"hi\"\n");
    let some = "function some\nreturns: List of Item\n    Place home = new Place with street \"a 'quote' ?\", floor 2\n    List of Item all = empty list\n    List of Text none = empty list\n    List of Text two = list \"x\", \"y\"\n\
        \x20   add new Item with id 1, name \"pear\", amount 3, price 1.5, sold true, tags none, place home, type 1 to all\n\
        \x20   add new Item with id 2, name \"Apple\", amount -2, price 0.1, sold false, note \"\", tags two, place home, old home, type 2 to all\n\
        \x20   add new Item with id 3, name \"\", amount 3, price 1.5, sold true, note \"né\", tags none, place home, type 1 to all\n\
        \x20   add new Item with id 4, name \"pea%\", amount 9, price 7.0, sold false, tags none, place home, type 7 to all\n\
        \x20   return all\n";
    let conditions = [
        "amount is 3",
        "amount is not limit",
        "3 is less than amount",
        "amount is at least limit and sold",
        "amount is at most 3 or sold is false",
        "price is 1.5",
        "price is not odd",
        "price is more than odd",
        "not price is odd",
        "price is more than amount",
        "not sold and not amount is 9",
        "sold is true and name is empty or name is \"pear\"",
        "name is not empty",
        "name contains part",
        "name contains \"\"",
        "name starts with \"pe\"",
        "name ends with \"r\"",
        "name ends with \"r\" and amount is 3",
        "name contains \"%\"",
        "name is \"{part}ar\"",
        "name is part",
        "name is street of place",
        "name of item is \"pear\"",
        "name of item is name",
        "street of place is street of home",
        "type is 1",
        "type is wanted",
        "tags contains \"x\"",
        "id is 2",
        "count of name is 4",
        "amount + 1 is 4",
        "any in others where id is type",
        "count of tags is 0 and amount is 3",
    ];
    let mut test = String::from(
        "test \"the same\"\nuses: ShopData\n    arrange\n        List of Item plain = some\n        Number limit = 3\n        Text part = \"pe\"\n\
         \x20       Id wanted = 2\n        Decimal zero = 0.0\n        Decimal odd = zero / zero\n        Place home = new Place with street \"a 'quote' ?\"\n\
         \x20       for each Item one in plain\n            add one to items\n            if sold of one\n                add one to others\n\
         \x20   act\n        Number size = count of items\n    assert\n        size is 4\n        items is plain\n",
    );
    // Everything is worked out above `act`, and compared below `assert`.
    let mut both = |i: String, ty: &str, code: &dyn Fn(&str) -> String| {
        let make = ["items", "plain"].map(|l| format!("        {ty} {l}{i} = {}\n", code(l))).concat();
        test = test.replace("    act\n", &format!("{make}    act\n"));
        test.push_str(&format!("        items{i} is plain{i}\n"));
    };
    for (i, cond) in conditions.iter().enumerate() {
        both(format!("count{i}"), "Number", &|l| format!("count of {l} where {cond}"));
        both(format!("any{i}"), "Boolean", &|l| format!("any in {l} where {cond}"));
        both(format!("all{i}"), "Boolean", &|l| format!("all in {l} where {cond}"));
        both(format!("query{i}"), "List of Item", &|l| format!("\n            from {l}\n            where {cond}"));
    }
    for (i, steps) in [
        "where amount is 3\nsort by name",
        "sort by name, z to a\ntake 2",
        "sort by amount, highest first",
        "sort by price, lowest first\nsort by name",
        "sort by id, newest first\nskip 1\ntake 2",
        "take 3\nskip 1",
        "take -1",
        "skip -1",
        "skip 99",
        "take 2\nwhere sold",
        "where name ends with \"r\" or sold\nsort by amount\ntake 1",
        "sort by count of name\nwhere sold",
        "sort by amount\nwhere sold\nwhere tags contains \"x\"\ntake 3",
    ]
    .iter()
    .enumerate()
    {
        let steps: String = steps.lines().map(|l| format!("\n            {l}")).collect();
        both(format!("steps{i}"), "List of Item", &|l| format!("\n            from {l}{steps}"));
    }
    let list = [("app.mko", start.as_str()), ("some.mko", some), ("tests.mko", &test)];
    let (said, code) = run("stored", &list);
    assert_eq!((said.contains("1 test, all good"), code), (true, 0), "{said}");
}

#[test]
fn every_test_has_its_own_database() {
    let start = server(
        "one for everyone: SavedMessages as MessageStore\n\
         action Send\ninput: Text text\nuses: MessageStore store\nreturns: Message\ncan fail\n\
         \x20   Message message = in store save with text\n    if text is \"bad\"\n        fail \"no\"\n    return message\n\
         action SendTwo\nuses: ChatData\nreturns: Number\n\
         \x20   Message one = run Send with \"good\"\n        if it fails\n            return 0\n\
         \x20   Message two = run Send with \"bad\"\n        if it fails\n            return count of messages\n    return 9\n\
         answer post \"/x\"\n    print \"hi\"\n",
    );
    let store = "contract MessageStore\nfunction save\ninput: Text text\nreturns: Message\n";
    let saved = "class SavedMessages\nacts as: MessageStore\nuses: ChatData\nfunction save\ninput: Text text\nreturns: Message\n\
        \x20   Message message = new Message with text text, channel_id 1\n    add message to messages\n    return message\n";
    let tests = "test \"it gets an id\"\nuses: ChatData\n    act\n        Message message = run Send with \"a\"\n    assert\n        id of message is 1\n        messages contains message\n\
        test \"it starts empty, and all is undone\"\nuses: ChatData\n    act\n        run Send with \"bad\"\n    assert\n        it fails with \"no\"\n        messages has no items\n\
        test \"only the inner action is undone\"\nuses: ChatData\n    act\n        Number size = run SendTwo\n    assert\n        size is 1\n        count of messages is 1\n\
        test \"more ways\"\nuses: ChatData\n    arrange\n        Message a = new Message with text \"a\", channel_id 1\n        Message b = new Message with text \"b\", channel_id 2, id 7\n        Message c = new Message with text \"c\", channel_id 2\n        add a, b to messages\n        add c to messages\n        add new Message with text \"d\", channel_id 3 to messages\n        remove a from messages\n\
        \x20       Message found = find in messages where channel_id is 2\n            if nothing\n                fail\n        Message late = last of messages\n            if nothing\n                fail\n        Message early = first of messages\n            if nothing\n                fail\n        Message odd = find in messages where text ends with \"c\"\n            if nothing\n                fail\n\
        \x20   act\n        Number size = count of messages\n    assert\n        size is 3\n        id of a is 1\n        id of c is 8\n        found is b\n        early is b\n        odd is c\n        id of late is 9\n        messages contains a is false\n        messages is not empty\n\
        test \"a fake needs no database\"\nuses: ChatData\n    arrange\n        fake MessageStore store\n            save gives new Message with text \"f\", channel_id 1\n    act\n        Message message = run Send with \"a\"\n    assert\n        id of message is 0\n        messages is empty\n";
    let tests = tests.replace("if nothing\n                fail\n", "if nothing\n                fail \"not found\"\n");
    let tests = tests.replace("        messages contains a is false\n", "");
    let list = [("app.mko", start.as_str()), ("b.mko", store), ("c.mko", saved), ("d.mko", &tests)];
    let (said, code) = run("own-database", &list);
    assert_eq!((said.contains("5 tests, all good"), code), (true, 0), "{said}");
}

/// What one visitor stores is there for another one, and after a restart.
#[test]
fn it_stays() {
    let start = server(
        "one for everyone: Store\nevent Sent\n    Message message\n\
         action Send\ninput: Text text\nuses: Store store\nreturns: Message\ncan fail\n\
         \x20   Message message = in store save with text\n    announce new Sent with message message\n\
         \x20   if text is \"bad\"\n        fail \"no\"\n    return message\n\
         when announced Sent news\nuses: ChatData\n    Message copy = new Message with channel_id 2, text text of message of news\n    add copy to messages\n\
         answer post \"/send\"\ninput: Message sent\nreturns: Message\ncan fail\n    return run Send with text of sent\n\
         answer load \"/all\"\nuses: ChatData\nreturns: List of Message\n    return messages\n\
         answer load \"/in/{channel}\"\ninput: Id channel\nuses: ChatData\nreturns: List of Message\n\
         \x20   List of Message found =\n        from messages\n        where channel_id is channel\n    return found\n\
         answer post \"/break\"\nuses: ChatData\n    Message twice = new Message with text \"x\", channel_id 5, id 1\n    add new Message with text \"y\", channel_id 5 to messages\n    add twice to messages\n\
         answer listen \"/live\"\nsends: Text\n    when announced Sent news\n        send text of message of news\n",
    );
    let store = "class Store\nuses: ChatData\nfunction save\ninput: Text text\nreturns: Message\n\
        \x20   Message message = new Message with text text, channel_id 1\n    add message to messages\n    return message\n";
    // Only what changes the database waits for the others.
    let list = files(&[("app.mko", &start), ("store.mko", store)]);
    let rust = marteko_lang::compile_files(&list).unwrap();
    assert_eq!(rust.matches(".begin()").count(), 3, "{rust}");

    let data = std::env::temp_dir().join(format!("marteko-database-{}", std::process::id()));
    std::fs::create_dir_all(&data).unwrap();
    let exe = Running::build("database", &list);
    let server = Running::launch(&exe, &data);
    let mut live = server.listen("/live");
    let send = |server: &Running, text: &str| {
        server.ask("POST", "/send", &format!("{{\"id\":0,\"channel_id\":0,\"text\":{text:?}}}"))
    };
    let first = "{\"text\":\"a\",\"id\":1,\"channel_id\":1}";
    assert_eq!(send(&server, "a"), format!("200 {first}"));
    assert!(send(&server, "bad").starts_with("400 "));
    // The database refuses the second one, so the first one is undone too.
    assert!(server.ask("POST", "/break", "").starts_with("500 "));
    assert_eq!(send(&server, "'); DROP TABLE messages; --").split(' ').next(), Some("200"));
    assert_eq!(live.next(), "\"a\"");
    assert_eq!(live.next(), "\"'); DROP TABLE messages; --\"");
    assert_eq!(server.ask("GET", "/in/5", ""), "200 []");
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..10 {
                    assert!(send(&server, "b").starts_with("200 "));
                    server.ask("GET", "/all", "");
                }
            });
        }
    });
    let all = server.ask("GET", "/all", "");
    assert_eq!(all.matches("\"id\"").count(), 164);
    drop(server);

    let server = Running::launch(&exe, &data);
    assert_eq!(server.ask("GET", "/all", ""), all);
    assert!(server.ask("GET", "/in/1", "").starts_with(&format!("200 [{first},")));
    drop(server);
    std::fs::remove_dir_all(&data).unwrap();
}

#[test]
fn update_rules() {
    let body = |line: &str| error(&answer(&format!("    {line}\n")));
    assert!(body("update \"a\" in messages").contains("Message"));
    assert!(body("update new Message with text \"a\", channel_id 1 to messages").contains("`in`"));
    assert!(body("Text text = \"a\"\n    update text in text").contains("you can only update something in a list"));
    assert!(body("List of Text texts = empty list\n    update \"a\" in texts").contains("has no `Id id`"));
    assert!(body("updat first in messages").contains("did you mean `update`?"));
    let without = server("answer post \"/x\"\ninput: Message message\n    update message in messages\n");
    assert!(error(&without).contains("add `uses: ChatData`"));
    // It is a change, so it is stored as a whole.
    let source = answer("input: Message message\n    update message in messages\n    update message in messages\n");
    let rust = rust(&source);
    assert_eq!(rust.matches(".begin()").count(), 1, "{rust}");
    assert_eq!(questions(&source), ["Question::new(What::Update, &__TABLES[0])"; 2]);
    // A function can still have this name.
    let own = "function update\ninput: Text text\n    print text\nupdate with \"a\"\n";
    assert!(marteko_lang::compile(own, "app.mko").is_ok());
}

#[test]
fn first_items_rules() {
    let with = |start: &str, more: &str| {
        let app = format!(
            "server Chat\n{TYPES}database ChatData\n    List of Message messages = {start}\n{more}answer post \"/x\"\n    print \"hi\"\n"
        );
        let some = "function some\nreturns: List of Message\n    return empty list\nfunction texts\nreturns: List of Text\n    return empty list\nfunction risky\nreturns: List of Message\ncan fail\n    fail \"no\"\n";
        (app, some)
    };
    let wrong = |start: &str, more: &str| {
        let (app, some) = with(start, more);
        error_in(&[("app.mko", &app), ("some.mko", some)])
    };
    assert!(wrong("texts", "").contains("List of Text"));
    assert!(wrong("som", "").contains("did you mean `some`?"));
    assert!(wrong("", "").contains("expected a value here"));
    assert!(wrong("messages", "").contains("that is not there yet"));
    assert!(wrong("risky", "").contains("nobody can handle that here"));
    assert!(wrong("kept", "List of Message kept = empty list\n").contains("unknown name `kept`"));
    // A function in the file of the server can use what the server keeps.
    let (app, some) = with("some", "");
    let both = app.replace("answer post", &format!("{some}answer post"));
    assert!(error(&both).contains("put this function in another file"));
    assert_eq!(analyze(files(&[("app.mko", &app), ("some.mko", some)])).error, None);
    let seen = analyze(files(&[("app.mko", &app), ("some.mko", some)]));
    assert_eq!(seen.definition(0, 7, 33).unwrap().line, 1);
}

/// The database and an ordinary list do the same.
#[test]
fn update_and_first_items() {
    let start = format!(
        "server Chat\n{TYPES}type Tag\n    Id id\ndatabase ChatData\n    List of Message messages = some\n    List of Tag tags\n\
         one for everyone: Memory with plain some\n\
         action Change\ninput: Id wanted, Text text\nuses: ChatData\nreturns: Message\ncan fail\n\
         \x20   Message message = find in messages where id is wanted\n        if nothing\n            fail \"there is no message {{wanted}}\"\n\
         \x20   set text of message to text\n    update message in messages\n    if text is \"bad\"\n        fail \"no\"\n    return message\n\
         answer post \"/change/{{wanted}}\"\ninput: Id wanted, Message sent\nreturns: Message\ncan fail\n    return run Change with wanted, text of sent\n\
         answer load \"/all\"\nuses: ChatData\nreturns: List of Message\n    return messages\n"
    );
    let some = "function some\nreturns: List of Message\n    List of Message all = empty list\n    add new Message with id 4, text \"a\", channel_id 1 to all\n    add new Message with text \"b\", channel_id 1 to all\n    return all\n";
    let memory = "class Memory\ninput: List of Message plain\nkeep: plain\nfunction change\ninput: Message message\nreturns: List of Message\n    update message in plain\n    return plain\n";
    let tests = "test \"it changes\"\nuses: ChatData, Memory memory\n    arrange\n        messages_are_empty\n        for each Message one in some\n            add one to messages\n        Tag tag = new Tag\n        add tag to tags\n        update tag in tags\n        Message unknown = new Message with id 99, text \"z\", channel_id 1\n        update unknown in messages\n    act\n        Message message = run Change with 4, \"new\"\n    assert\n        text of message is \"new\"\n        messages contains message\n        in memory change with message contains message\n        count of messages is 2\n        count of tags is 1\n\
        test \"it starts empty\"\nuses: ChatData\n    act\n        Number size = count of messages\n    assert\n        size is 0\n";
    let tests = tests.replace("        messages_are_empty\n", "");
    let list = [("app.mko", start.as_str()), ("some.mko", some), ("memory.mko", memory), ("tests.mko", &tests)];
    let (said, code) = run("update", &list);
    assert_eq!((said.contains("2 tests, all good"), code), (true, 0), "{said}");

    let data = std::env::temp_dir().join(format!("marteko-update-{}", std::process::id()));
    std::fs::create_dir_all(&data).unwrap();
    let exe = Running::build("update-server", &files(&list[..3]));
    let change = |server: &Running, id: u64, text: &str| {
        server.ask("POST", &format!("/change/{id}"), &format!("{{\"id\":0,\"channel_id\":0,\"text\":{text:?}}}"))
    };
    let server = Running::launch(&exe, &data);
    let second = "{\"text\":\"b\",\"id\":5,\"channel_id\":1}";
    assert_eq!(server.ask("GET", "/all", ""), format!("200 [{{\"text\":\"a\",\"id\":4,\"channel_id\":1}},{second}]"));
    assert!(change(&server, 4, "new").starts_with("200 "));
    assert!(change(&server, 4, "bad").starts_with("400 "));
    assert!(change(&server, 9, "x").starts_with("400 "));
    drop(server);
    let server = Running::launch(&exe, &data);
    assert_eq!(server.ask("GET", "/all", ""), format!("200 [{{\"text\":\"new\",\"id\":4,\"channel_id\":1}},{second}]"));
    drop(server);
    std::fs::remove_dir_all(&data).unwrap();
}

#[test]
fn what_a_database_is() {
    let source = "server Chat\ntype Message\n    Id id\n    Text text\n// Everything that stays\ndatabase ChatData\n    List of Message messages\nanswer load \"/x\"\nuses: ChatData\nreturns: Number\n    return count of messages where text is \"a\"\n";
    let seen = analyze(files(&[("app.mko", source)]));
    assert_eq!(seen.error, None);
    let uses = seen.hover(0, 9, 8).unwrap();
    assert_eq!(
        (uses.code.as_str(), uses.comment.as_str()),
        ("database ChatData\n    List of Message messages", "Everything that stays")
    );
    let messages = seen.hover(0, 11, 22).unwrap();
    assert_eq!(
        (messages.code.as_str(), messages.note.as_str()),
        ("List of Message messages", "in the database ChatData")
    );
    assert_eq!(seen.definition(0, 11, 22).unwrap().line, 7);
    assert_eq!(seen.hover(0, 11, 38).unwrap().note, "field of Message");
}

#[test]
fn half_typed() {
    let source = answer(
        "input: Id channel\n    Message message = new Message with text \"a\", channel_id channel\n    add message to messages\n    set text of message to \"b\"\n    update message in messages\n    remove message from messages\n\
         \x20   List of Message found =\n        from messages\n        where channel_id is channel and text is not empty\n        sort by text\n        take 5\n    print count of found\n\
         \x20   Message last = last of messages\n        if nothing\n            return\n    print any in messages where id is id of last\n",
    );
    assert_eq!(analyze(files(&[("app.mko", &source)])).error, None);
    for end in 0..source.len() {
        analyze(files(&[("app.mko", &source[..end])]));
        // One letter is missing.
        analyze(files(&[("app.mko", &format!("{}{}", &source[..end], &source[end + 1..]))]));
    }
}

/// `set` and `remove` below `from`: the database does it when it can.
#[test]
fn many_at_once() {
    const PENS: &str = "server Shop\ntype Pen\n    Id id\n    Text colour\n    Number amount\n    Boolean sold\n    optional Number size\n    List of Text tags\ndatabase ShopData\n    List of Pen pens\n";
    let block = |start: &str, lines: &str| format!("{start}uses: ShopData\n    from pens\n    {}\n", lines.replace('\n', "\n    "));
    let asked = |lines: &str| questions(&format!("{PENS}answer post \"/x\"
    print \"hi\"
{}", block("action Change\ninput: Text wanted, Number most\n", lines)));
    assert_eq!(
        asked("where colour is wanted\nwhere amount is at most most\nset sold to true"),
        ["Question { tests: &[Test::Compare(Compare::Is, Field(\"colour\"), Given, Text), Test::Compare(Compare::AtMost, Field(\"amount\"), Given, Whole)], set: &[\"sold\"], ..Question::new(What::UpdateAll, &__TABLES[0])"]
    );
    assert_eq!(asked("where true\nset sold to true, colour to wanted"), ["Question { set: &[\"sold\", \"colour\"], ..Question::new(What::UpdateAll, &__TABLES[0])"]);
    assert_eq!(asked("where true\nremove"), ["Question::new(What::RemoveAll, &__TABLES[0])"]);
    // Here Rust has to help.
    let found = asked("where colour ends with \"d\"\nremove");
    assert!(found[0].contains("What::Items") && found[1].contains("What::Remove,"), "{found:?}");
    let found = asked("where sold\nset amount to amount + 1");
    assert!(found[0].contains("What::Items") && found[1].contains("What::Update,"), "{found:?}");

    let wrong = format!("{PENS}answer post \"/x\"
    print \"hi\"
{}", block("action Change\n", "where true\nset id to 5"));
    assert!(error(&wrong).contains("never changes"), "{}", error(&wrong));

    let changes = [
        "where colour is wanted\nset sold to true",
        "where sold\nset amount to amount + count of pens",
        "where colour ends with \"e\" and not sold\nset size to 3",
        "where size_is_not_there\nset tags to list \"x\", wanted",
        "where colour starts with \"g\"\nremove",
        "where colour ends with \"k\"\nremove",
    ];
    let mut app = PENS.to_string();
    for (i, lines) in changes.iter().enumerate() {
        app += &block(&format!("action Change{i}\ninput: Text wanted\n"), &lines.replace("size_is_not_there", "amount is 1"));
    }
    app += "answer post \"/x\"\n    print \"hi\"\n";
    let pen = |colour: &str, amount: i32| format!("        add new Pen with colour \"{colour}\", amount {amount}, sold false, tags empty list to pens\n");
    let pens = [pen("red", 1), pen("blue", 1), pen("green", 5), pen("black", 6)].concat();
    let runs: String = (0..changes.len() - 1).map(|i| format!("        run Change{i} with \"red\"\n")).collect();
    let test = format!(
        "test \"changes\"\nuses: ShopData\n    arrange\n{pens}{runs}    act\n        run Change5 with \"red\"\n    assert\n        count of pens is 2\n        any in pens where colour is \"red\" and sold and amount is 5\n        any in pens where colour is \"blue\" and not sold and amount is 1 and tags contains \"red\"\n"
    );
    let (said, code) = run("many", &[("app.mko", app.as_str()), ("b.mko", &test)]);
    assert_eq!(code, 0, "{said}");
}

/// The database counts and adds when it can. Otherwise it gives the items.
#[test]
fn groups_in_the_database() {
    const PENS: &str = "server Shop\ntype Pen\n    Id id\n    Text colour\n    Decimal price\n    Number amount\n    Boolean sold\n\
        type ColourCount\n    Text colour\n    Number pens\n    Decimal total\n    Number amount\ndatabase ShopData\n    List of Pen pens\n";
    const ALL: &str = "select new ColourCount with colour colour, pens count of group, total sum of price, amount sum of amount";
    let query = |steps: &str| format!("        from pens\n        {}\n", steps.replace('\n', "\n        "));
    let asked = |steps: &str| questions(&format!("{PENS}answer load \"/x\"\nuses: ShopData\nreturns: List of ColourCount\n    List of ColourCount found =\n{}    return found\n", query(steps)));

    let whole = asked(&format!("where not sold\ngroup by colour\n{ALL}\nsort by total, highest first\ntake 2"));
    assert_eq!(whole, ["Question { tests: &[Test::Not(&Test::Is(\"sold\"))], by: \"colour\", sums: &[\"price\", \"amount\"], ..Question::new(What::Groups, &__TABLES[0])"]);
    let rest = [
        format!("take 5\ngroup by colour\n{ALL}"),
        format!("where colour ends with \"d\"\ngroup by colour\n{ALL}"),
        format!("group by colour\n{}", ALL.replace("count of group", "count of group where sold")),
    ];
    for steps in &rest {
        assert!(asked(steps)[0].contains("What::Items"), "{steps}");
    }

    // Both ways give the same.
    let mut answers = String::new();
    for (i, steps) in [format!("group by colour\n{ALL}"), format!("take 100\ngroup by colour\n{ALL}")].iter().enumerate() {
        answers += &format!("action Counts{i}\nuses: ShopData\nreturns: List of ColourCount\n    List of ColourCount found =\n{}    return found\n", query(steps));
    }
    let start = format!("{PENS}{answers}answer post \"/x\"\n    print \"hi\"\n");
    let pen = |colour: &str, price: &str, amount: i32| format!("        add new Pen with colour \"{colour}\", price {price}, amount {amount}, sold false to pens\n");
    let pens = [pen("red", "2.5", 1), pen("blue", "1.25", 2), pen("red", "0.5", 3)].concat();
    let test = format!("test \"the same\"\nuses: ShopData\n    arrange\n{pens}        List of ColourCount a = run Counts0\n    act\n        List of ColourCount b = run Counts1\n    assert\n        a is b\n        count of a is 2\n        any in a where colour is \"red\" and pens is 2 and total is 3 and amount is 4\n");
    let (said, code) = run("groups", &[("app.mko", start.as_str()), ("b.mko", &test)]);
    assert_eq!(code, 0, "{said}");
}

/// The database groups by several fields and finds the highest and lowest numbers when it can.
#[test]
fn groups_by_several_fields_and_finds_extrema_in_the_database() {
    const PENS: &str = "server Shop\ntype Pen\n    Id id\n    Text colour\n    Number size\n    Number amount\n\
        type ColourSize\n    Text colour\n    Number size\n    Number pens\n    optional Number high\n    optional Number low\n\
        database ShopData\n    List of Pen pens\n";
    let query = |steps: &str| format!("        from pens\n        {}\n", steps.replace('\n', "\n        "));
    let asked = |steps: &str| questions(&format!("{PENS}answer load \"/x\"\nuses: ShopData\nreturns: List of ColourSize\n    List of ColourSize found =\n{}    return found\n", query(steps)));

    let whole = asked("group by colour, size\nselect new ColourSize with colour colour, size size, pens count of group, high highest of amount in group, low lowest of amount in group");
    assert_eq!(whole[0], "Question { keys: &[\"colour\", \"size\"], sums: &[], extrema: &[(\"amount\", Extremum::Highest), (\"amount\", Extremum::Lowest), ], ..Question::new(What::Groups, &__TABLES[0])");

    // With one field it keeps the older `by`.
    let one = asked("group by colour\nselect new ColourSize with colour colour, size 0, pens count of group, high highest of amount in group, low lowest of amount in group");
    assert_eq!(one[0], "Question { by: \"colour\", sums: &[], extrema: &[(\"amount\", Extremum::Highest), (\"amount\", Extremum::Lowest), ], ..Question::new(What::Groups, &__TABLES[0])");
}

#[test]
fn match_chains_three_stored_lists() {
    let app = r#"server Shop
type Order
    Id id
    Number customerNumber
type Customer
    Id id
    Number customerNumber
    Number regionNumber
    Text name
type Region
    Id id
    Number regionNumber
    Text label
database ShopData
    List of Order orders
    List of Customer customers
    List of Region regions
action CustomerNames
uses: ShopData
returns: List of Text
    List of Text names =
        from orders as order
            match customers as customer where customerNumber of customer is customerNumber of order
            match regions as region where regionNumber of region is regionNumber of customer
            select "{name of customer} in {label of region}"
    return names
answer load "/names"
uses: ShopData
returns: List of Text
    return run CustomerNames
"#;
    let test = r#"test "match orders to customers"
uses: ShopData
    arrange
        add new Order with customerNumber 8 to orders
        add new Order with customerNumber 9 to orders
        add new Customer with customerNumber 8, regionNumber 1, name "Ada" to customers
        add new Region with regionNumber 1, label "North" to regions
    act
        List of Text names = run CustomerNames
    assert
        count of names is 1
        names contains "Ada in North"
"#;
    let (said, code) = run("match-stored", &[("app.mko", app), ("match.mko", test)]);
    assert_eq!(code, 0, "{said}");
}

#[test]
fn sqlite_match_agrees_with_in_memory_rows() {
    let app = r#"server Shop
type Order
    Id id
    Number key
type Customer
    Id id
    Number key
    Number region
type Region
    Id id
    Number key
type ResultRow
    Number customer
    optional Region region
database ShopData
    List of Order orders
    List of Customer customers
    List of Region regions
action FindMatches
uses: ShopData
returns: List of ResultRow
    List of ResultRow rows =
        from orders as order
            match customers as customer where key of customer is key of order
            match if found regions as region where region of customer is key of region
            select new ResultRow with customer region of customer, region region
    return rows
action FindInMemory
uses: ShopData
returns: List of ResultRow
    List of Order plain = orders
    List of ResultRow rows =
        from plain as order
            match customers as customer where key of customer is key of order
            match if found regions as region where region of customer is key of region
            select new ResultRow with customer region of customer, region region
    return rows
answer load "/matches"
returns: List of ResultRow
    return run FindMatches
"#;
    let compiled = marteko_lang::compile(app, "app.mko").unwrap();
    assert_eq!(compiled.matches(".database_match(").count(), 1);
    assert!(compiled.contains("optional: true"));
    let test = r#"test "orders, duplicates and left misses agree"
uses: ShopData
    arrange
        add new Order with key 8 to orders
        add new Order with key 9 to orders
        add new Customer with key 8, region 1 to customers
        add new Customer with key 8, region 2 to customers
        add new Region with key 1 to regions
        add new Region with key 1 to regions
        List of ResultRow expected = run FindInMemory
    act
        List of ResultRow actual = run FindMatches
    assert
        count of actual is 3
        actual is expected
test "empty inputs agree"
    arrange
        List of ResultRow expected = run FindInMemory
    act
        List of ResultRow actual = run FindMatches
    assert
        actual has no items
        actual is expected
"#;
    let (said, code) = run("sqlite-match-parity", &[("app.mko", app), ("match.mko", test)]);
    assert_eq!(code, 0, "{said}");
}

#[test]
fn numeric_aggregates_read_stored_lists_and_groups() {
    let app = r#"server Shop
type Sale
    Id id
    Text day
    Number shop
    Number price
type Daily
    Text day
    Number shop
    optional Number high
    optional Number low
    optional Decimal mean
database ShopData
    List of Sale sales
action DailySales
uses: ShopData
returns: List of Daily
    List of Daily found =
        from sales
        group by day, shop
        select new Daily with day day, shop shop, high highest of price in group, low lowest of price in group, mean average of price in group
    return found
action AverageSale
uses: ShopData
returns: Decimal
    Decimal result = average of price in sales
        if nothing
            return 0
    return result
answer load "/daily"
uses: ShopData
returns: List of Daily
    return run DailySales
"#;
    let test = r#"test "daily sales aggregates"
uses: ShopData
    arrange
        Decimal emptyAverage = run AverageSale
        add new Sale with day "Mon", shop 1, price 2 to sales
        add new Sale with day "Mon", shop 1, price 5 to sales
        add new Sale with day "Mon", shop 2, price 8 to sales
        add new Sale with day "Tue", shop 1, price 1 to sales
        Decimal overall = run AverageSale
    act
        List of Daily found = run DailySales
    assert
        emptyAverage is 0
        overall is 4
        count of found is 3
        found contains new Daily with day "Mon", shop 1, high 5, low 2, mean 3.5
        found contains new Daily with day "Mon", shop 2, high 8, low 8, mean 8.0
        found contains new Daily with day "Tue", shop 1, high 1, low 1, mean 1.0
"#;
    let (said, code) = run("numeric-aggregates", &[("app.mko", app), ("aggregate.mko", test)]);
    assert_eq!(code, 0, "{said}");
}

/// Highest and lowest run in the database when the select has no average.
#[test]
fn highest_and_lowest_run_in_the_database() {
    let app = r#"server Shop
type Pen
    Id id
    Text colour
    Number size
    Number amount
type ColourSize
    Text colour
    Number size
    Number pens
    optional Number high
    optional Number low
database ShopData
    List of Pen pens
action Counts
uses: ShopData
returns: List of ColourSize
    List of ColourSize found =
        from pens
        group by colour, size
        select new ColourSize with colour colour, size size, pens count of group, high highest of amount in group, low lowest of amount in group
    return found
answer load "/counts"
uses: ShopData
returns: List of ColourSize
    return run Counts
"#;
    let test = r#"test "extrema in the database"
uses: ShopData
    arrange
        add new Pen with colour "red", size 1, amount 3 to pens
        add new Pen with colour "red", size 1, amount 7 to pens
        add new Pen with colour "red", size 2, amount 2 to pens
        add new Pen with colour "blue", size 1, amount -5 to pens
    act
        List of ColourSize found = run Counts
    assert
        count of found is 3
        found contains new ColourSize with colour "red", size 1, pens 2, high 7, low 3
        found contains new ColourSize with colour "red", size 2, pens 1, high 2, low 2
        found contains new ColourSize with colour "blue", size 1, pens 1, high -5, low -5
"#;
    let (said, code) = run("groups-extrema", &[("app.mko", app), ("extrema.mko", test)]);
    assert_eq!(code, 0, "{said}");
}

#[test]
fn database_scales_decimal_with_typed_parameters() {
    let app = r#"server Shop
type Pen
    Id id
    Text colour
    Decimal price
database ShopData
    List of Pen pens
action Adjust
input: Text chosen, Number factor
uses: ShopData
    from pens
    where colour is chosen
    set price to price * factor
answer load "/pens"
uses: ShopData
returns: List of Pen
    List of Pen found =
        from pens
        where true
    return found
"#;
    let generated = rust(app);
    assert!(generated.contains("scale: true"));
    assert!(generated.contains("try_scale_decimal"));
    let test = r#"test "scale only matching rows"
uses: ShopData
    arrange
        add new Pen with colour "deep\nred", price 2.5 to pens
        add new Pen with colour "blue", price 5 to pens
    act
        run Adjust with "deep\nred", 3
    assert
        any in pens where colour is "deep\nred" and price is 7.5
        any in pens where colour is "blue" and price is 5
        count of pens is 2
"#;
    let (said, code) = run("decimal-scale", &[("app.mko", app), ("scale.mko", test)]);
    assert_eq!(code, 0, "{said}");
}
