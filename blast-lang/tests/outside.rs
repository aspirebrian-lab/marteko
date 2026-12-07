//! Asking other servers something: `load`, `post`, `put`, `patch` and `delete` on a
//! server, and `api`.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Running, error_in, files, run};

const SETTINGS: &str = "environments: dev, prd

secrets
    prd = azure \"https://shop.vault.azure.net\"

settings Shop
    Text url = \"http://127.0.0.1:1\"
    Secret key = secret \"shop-key\"
";

const ITEMS: &str = "type Item
    Id id
    Text name is not empty
    Decimal price

type NewItem
    Text name
    Decimal price

api Items
uses: Shop shop
address: url of shop
header: \"Authorization\" is \"Bearer {key of shop}\"
header: \"X-Key\" is key of shop
wait at most: 1 second

function find
input: Text name
returns: Item
    load \"/items/{name}\"

function search
input: Text text
returns: List of Item
    load \"/items?text={text}&sort=name\"

function start
input: NewItem wanted
returns: Item
    post wanted to \"/items\"

function change
input: Item item
    put item to \"/items/{id of item}\"

function raise
input: Id id, Decimal price
returns: Item
    return patch price to \"/items/{id}/price\"

function remove
input: Id id
    delete \"/items/{id}\"
";

const APP: &str = "server Demo

Number visits = 0

answer post \"/visit\"
returns: Number
    set visits to visits + 1
    return visits

answer load \"/find\"
input: Text name
uses: Items items
returns: Item
can fail
    return in items find with name

answer load \"/search\"
input: Text text
uses: Items items
returns: Number
    List of Item found = in items search with text
        if it fails
            return 0 - 1
    return count of found + visits

answer post \"/everything\"
input: NewItem sent
uses: Items items
returns: Decimal
can fail
    Item item = in items start with sent
    in items change with item
    Item raised = in items raise with id of item, 9.5
    in items remove with id of item
    return price of raised

answer load \"/plain\"
input: Text name
uses: Shop shop
returns: Text
can fail
    Item item = load \"{url of shop}/items/{name}?key={key of shop}\"
        if it fails
            fail \"no item: {error}\"
    post name of item to \"{url of shop}/seen\"
    Item copy = post item to \"{url of shop}/items\"
    return name of copy
";

type Seen = Arc<Mutex<Vec<String>>>;

/// The other server. Keeps what was asked: the first line, the keys, and what was sent.
fn shop() -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let seen = Seen::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let log = log.clone();
            std::thread::spawn(move || {
                let mut stream = BufReader::new(stream.unwrap());
                let mut head = Vec::new();
                for line in stream.by_ref().lines() {
                    match line {
                        Ok(line) if line.is_empty() => break,
                        Ok(line) => head.push(line),
                        Err(_) => return,
                    }
                }
                let header = |name: &str| {
                    head.iter().find_map(|l| {
                        let (n, value) = l.split_once(": ")?;
                        n.eq_ignore_ascii_case(name).then(|| value.to_string())
                    })
                };
                let length = header("content-length").map_or(0, |l| l.parse().unwrap());
                let mut body = vec![0; length];
                stream.read_exact(&mut body).unwrap();
                let first = head.first().map_or("", |l| l.trim_end_matches(" HTTP/1.1")).to_string();
                let keys = [header("authorization"), header("x-key")];
                let keys: String = keys.into_iter().flatten().map(|k| format!(" [{k}]")).collect();
                let body = String::from_utf8(body).unwrap();
                log.lock().unwrap().push(format!("{first}{keys} {body}").trim_end().to_string());
                let item = r#"{"id":3,"name":"tea","price":2}"#;
                let (status, reply) = match first.as_str() {
                    f if f.contains("slow") => {
                        std::thread::sleep(Duration::from_secs(3));
                        (200, item.to_string())
                    }
                    f if f.contains("odd") => (200, r#"{"id":3,"name":"","price":2}"#.into()),
                    f if f.contains("none") => (404, String::new()),
                    f if f.contains("?text") => (200, format!("[{item},{item}]")),
                    f if f.starts_with("PUT") || f.starts_with("DELETE") || f.contains("seen") => (204, String::new()),
                    f if f.starts_with("PATCH") => (200, r#"{"id":3,"name":"tea","price":9.5}"#.into()),
                    _ => (200, item.into()),
                };
                let _ = write!(
                    stream.get_mut(),
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}",
                    reply.len()
                );
            });
        }
    });
    (address, seen)
}

fn start(name: &str, app: &str, more: &[(&str, &str)]) -> (Running, Seen) {
    let mut list = vec![("app.blast", app), ("items.blast", ITEMS), ("app.settings", SETTINGS)];
    list.extend(more);
    let exe = Running::build(name, &files(&list));
    let data = std::env::temp_dir().join(format!("blast-server-test-{name}/data"));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    let (address, seen) = shop();
    (Running::launch_with(&exe, &data, &[("Shop__url", &address), ("Shop__key", "k1")]), seen)
}

#[test]
fn an_api_and_loose_calls() {
    let (server, seen) = start("outside", APP, &[]);
    let asked = || std::mem::take(&mut *seen.lock().unwrap());

    // What is filled in stays one part of the address.
    assert_eq!(server.ask("GET", "/find?name=a%2Fb%3Fc", ""), "200 {\"id\":3,\"name\":\"tea\",\"price\":2}");
    assert_eq!(asked(), ["GET /items/a%2Fb%3Fc [Bearer k1] [k1]"]);
    assert_eq!(server.ask("GET", "/search?text=a%26b", ""), "200 2");
    assert_eq!(asked(), ["GET /items?text=a%26b&sort=name [Bearer k1] [k1]"]);

    let new = r#"{"name":"tea","price":2}"#;
    assert_eq!(server.ask("POST", "/everything", new), "200 9.5");
    assert_eq!(
        asked(),
        [
            "POST /items [Bearer k1] [k1] {\"name\":\"tea\",\"price\":2}",
            "PUT /items/3 [Bearer k1] [k1] {\"id\":3,\"name\":\"tea\",\"price\":2}",
            "PATCH /items/3/price [Bearer k1] [k1] 9.5",
            "DELETE /items/3 [Bearer k1] [k1]",
        ]
    );

    assert_eq!(server.ask("GET", "/plain?name=x", ""), "200 \"tea\"");
    assert_eq!(
        asked(),
        ["GET /items/x?key=k1", "POST /seen \"tea\"", "POST /items {\"id\":3,\"name\":\"tea\",\"price\":2}"]
    );

    // What goes wrong.
    let fails = |path: &str| server.ask("GET", path, "");
    assert_eq!(fails("/find?name=none"), "400 {\"error\":\"Items answers 404\"}");
    assert_eq!(
        fails("/find?name=odd"),
        "400 {\"error\":\"Items gives something else than expected: `name` is empty\"}"
    );
    assert_eq!(fails("/find?name=.."), "400 {\"error\":\"a part of the address for Items is empty or `..`\"}");
    assert_eq!(fails("/search?text=none"), "200 -1");
    let plain = fails("/plain?name=none");
    assert!(plain.starts_with("400 {\"error\":\"no item: 127.0.0.1:") && plain.ends_with(" answers 404\"}"), "{plain}");

    // Others go on while one waits, also when they change what the server keeps.
    std::thread::scope(|s| {
        let slow = s.spawn(|| server.ask("GET", "/search?text=slow", ""));
        std::thread::sleep(Duration::from_millis(300));
        let begin = Instant::now();
        assert_eq!(server.ask("POST", "/visit", ""), "200 1");
        assert!(begin.elapsed() < Duration::from_millis(400), "{:?}", begin.elapsed());
        assert!(!slow.is_finished());
        assert_eq!(slow.join().unwrap(), "200 -1");
    });
    assert_eq!(fails("/find?name=slow"), "400 {\"error\":\"Items takes longer than 1 second\"}");
}

#[test]
fn the_database_is_free_while_an_answer_waits() {
    let app = "server Demo

answer post \"/buy\"
input: Text text
uses: Data, Items items
returns: Number
can fail
    add new Order with text text to orders
    Item item = in items find with text
    add new Order with text \"paid {name of item}\" to orders
    if text is \"late\"
        fail \"too late\"
    return count of orders

answer post \"/quick\"
uses: Data
returns: Number
    add new Order with text \"quick\" to orders
    return count of orders

answer load \"/orders\"
uses: Data
returns: List of Text
    List of Text all =
        from orders
        sort by id
        select text
    return all
";
    // `post` has one input in what is sent, and that is a Text here.
    let data = "database Data\n    List of Order orders\n\ntype Order\n    Id id\n    Text text\n";
    let (server, _) = start("outside-data", app, &[("data.blast", data)]);

    assert_eq!(server.ask("POST", "/buy", "\"tea\""), "200 2");
    // What was stored before the call stays, what comes after it is undone.
    assert_eq!(server.ask("POST", "/buy", "\"late\""), "400 {\"error\":\"too late\"}");
    std::thread::scope(|s| {
        s.spawn(|| server.ask("POST", "/buy", "\"slow\""));
        std::thread::sleep(Duration::from_millis(300));
        let begin = Instant::now();
        assert_eq!(server.ask("POST", "/quick", ""), "200 5");
        assert!(begin.elapsed() < Duration::from_millis(400), "{:?}", begin.elapsed());
    });
    assert_eq!(
        server.ask("GET", "/orders", ""),
        "200 [\"tea\",\"paid tea\",\"late\",\"slow\",\"quick\"]"
    );
}

#[test]
fn tests_never_go_outside() {
    let app = "server Demo

answer load \"/price\"
input: Text name
uses: Items items
returns: Decimal
can fail
    return run Price with name
";
    let price = "action Price
input: Text name
uses: Items items
returns: Decimal
can fail
    Item item = in items find with name
        if it fails
            fail \"no price: {error}\"
    return price of item

action Far
returns: Decimal
can fail
    Decimal price = load \"https://example.com/price\"
    return price

test \"the price\"
    arrange
        fake Items items
            find gives new Item with id 1, name \"tea\", price 2.5
    act
        Decimal price = run Price with \"tea\"
    assert
        price is 2.5
        find of items ran once
        find of items ran with \"tea\"

test \"the shop is closed\"
    arrange
        fake Items items
            find fails with \"closed\"
    act
        run Price with \"tea\"
    assert
        it fails with \"no price: closed\"

test \"without a fake\"
    act
        Decimal price = run Price with \"tea\"
    assert
        price is 2.5

test \"a loose call\"
    act
        Decimal price = run Far
    assert
        price is 2.5
";
    let app = app.replace("uses: Items items\n", "");
    let (said, code) = run(
        "outside",
        &[("app.blast", &app), ("price.blast", price), ("items.blast", ITEMS), ("app.settings", SETTINGS)],
    );
    assert_eq!(code, 3, "{said}");
    assert!(said.contains("this asks Items, and a test never goes outside; write `fake Items items` in `arrange`"), "{said}");
    assert!(said.contains("this asks another server, and a test never goes outside; put this call in an `api`"), "{said}");
}

/// An answer with this block, next to the api `Items`.
fn wrong(block: &str) -> String {
    let app = format!("server Demo\n\nanswer post \"/x\"\nuses: Items items, Shop shop\ncan fail\n{block}\n");
    error_in(&[("app.blast", &app), ("items.blast", ITEMS), ("app.settings", SETTINGS)])
}

#[test]
fn what_is_wrong_in_a_call() {
    let cases = [
        ("    load \"https://a.com\"", "nothing is done with what comes back"),
        ("    Item item = load \"/items\"", "not the whole address"),
        ("    Item item = load \"https://a.com/a b\"", "a space in this address"),
        ("    Secret secret = load \"https://a.com\"", "a Secret cannot come from another server"),
        ("    post key of shop to \"https://a.com\"", "a Secret cannot be sent | a Secret can go in a `header:`"),
        ("    print \"{key of shop}\"", "cannot be put in a text"),
        ("    post 3 to \"https://a.com\"\n        if it works\n            print \"ok\"", "`if it works` is for a page"),
        ("    Item item = put 3 in \"https://a.com\"", "expected `to` here"),
    ];
    for (block, said) in cases {
        let error = wrong(block);
        assert!(error.contains(said), "{block}\n{error}");
    }
    // Every call can fail.
    let app = "server Demo\n\nanswer load \"/x\"\nreturns: Text\n    Text text = load \"https://a.com\"\n    return text\n";
    assert!(error_in(&[("app.blast", app)]).starts_with("`load` can fail, and that is not handled"));
    let program = "Text text = load \"https://a.com\"\n";
    assert!(error_in(&[("app.blast", program)]).starts_with("only a server and a page can use `load`"));
    let page = "page Home\n\nText text = \"\"\n\nshow\n    title text\n\nfunction go\n    delete \"/api/x\"\n";
    assert!(error_in(&[("app.blast", page)]).starts_with("a page cannot use `delete` here"));
}

#[test]
fn what_is_wrong_in_an_api() {
    let wrong = |api: &str| {
        let app = "server Demo\n\nanswer load \"/x\"\nreturns: Number\n    return 1\n";
        error_in(&[("app.blast", app), ("shop.blast", api), ("app.settings", SETTINGS)])
    };
    let get = "\nfunction get\nreturns: Text\n    load \"/x\"\n";
    let cases = [
        (format!("api Far\n{get}"), "where is Far? It has no `address:`"),
        ("api Far\naddress: \"https://a.com\"\n".into(), "there is nothing to ask Far"),
        (format!("api Far\naddress: \"https://a.com\"\naddress: \"https://b.com\"\n{get}"), "has this line already"),
        (format!("api Far\naddress: \"https://a.com\"\nheader: \"A B\" is \"x\"\n{get}"), "only letters, digits"),
        (format!("api Far\naddress: \"https://a.com\"\nheader: \"Host\" is \"x\"\n{get}"), "BLAST sends \"Host\" itself"),
        (format!("api Far\naddress: \"https://a.com\"\nheader: \"A\" is \"x\"\nheader: \"a\" is \"x\"\n{get}"), "is here already"),
        (format!("api Far\naddress: \"https://a.com\"\nwait at most: 0 seconds\n{get}"), "from 1 to 600"),
        (format!("api Far\naddress: \"https://a.com\"\nwait at most: 11 minutes\n{get}"), "at most 10 minutes"),
        (format!("api Far\nuses: Shop shop\naddress: shop\n{get}"), "does not fit here"),
        (
            "api Far\naddress: \"https://a.com\"\n\nfunction get\nreturns: Text\n    load \"https://a.com/x\"\n".into(),
            "in an `api`, an address starts with `/`",
        ),
        (
            "api Far\naddress: \"https://a.com\"\n\nfunction get\n    load \"/x\"\n".into(),
            "nothing is done with what comes back",
        ),
        (
            "api Far\naddress: \"https://a.com\"\n\nprint 3\n".into(),
            "this line is inside api Far, but it is not a function",
        ),
    ];
    for (api, said) in cases {
        let error = wrong(&api);
        assert!(error.contains(said), "{api}\n{error}");
    }
    let far = format!("api Far\naddress: \"https://a.com\"\n{get}");
    let program = error_in(&[("app.blast", "print 3\n"), ("far.blast", &far)]);
    assert!(program.starts_with("only a server has an `api`"), "{program}");
    let app = "server Demo\n\none for everyone: Far\n\nanswer load \"/x\"\nreturns: Number\n    return 1\n";
    let twice = error_in(&[("app.blast", app), ("far.blast", &far)]);
    assert!(twice.starts_with("Far is an `api`, and BLAST makes that itself"), "{twice}");
}

#[test]
fn nobody_waits_for_another_server() {
    let wrong = |app: &str, more: &str| error_in(&[("app.blast", app), ("more.blast", more)]);
    let direct = wrong(
        "server Demo\n\nNumber visits = 0\n\nanswer load \"/x\"\nreturns: Text\ncan fail\n    set visits to visits + 1\n    Text text = load \"https://a.com\"\n    return text\n",
        "type A\n    Text a\n",
    );
    assert!(direct.starts_with("this answer changes `visits` and asks another server"), "{direct}");
    // Through a function in another file, and a function of the server.
    let far = wrong(
        "server Demo\n\nNumber visits = 0\n\nfunction count\n    set visits to visits + 1\n\nevery hour\n    Text text = get\n    count\n\nanswer load \"/x\"\nreturns: Number\n    return visits\n",
        "function get\nreturns: Text\ncan fail\n    return load \"https://a.com\"\n",
    );
    assert!(far.starts_with("this block changes what the server keeps and asks another server"), "{far}");

    let class = |life: &str| {
        (
            format!("server Demo\n\n{life}: Prices with last 0\n\nanswer load \"/x\"\nuses: Prices prices\nreturns: Number\ncan fail\n    return in prices get\n"),
            "class Prices\ninput: Number last\nkeep: last\n\nfunction get\nreturns: Number\ncan fail\n    Number price = load \"https://a.com\"\n    set last to price\n    return last\n",
        )
    };
    let (app, prices) = class("one for everyone");
    let shared = wrong(&app, prices);
    assert!(shared.starts_with("Prices is one for everyone: `get` changes what it keeps, and `get` asks"), "{shared}");
    // Here nobody else has it.
    let (app, prices) = class("one per request");
    blast_lang::compile_files(&files(&[("app.blast", &app), ("more.blast", prices)])).unwrap();

    let other = wrong(
        "server Demo\n\none for everyone: Far as Prices\n\nanswer load \"/x\"\nuses: Prices prices\nreturns: Number\ncan fail\n    return in prices get\n",
        "contract Prices\n\nfunction get\nreturns: Number\ncan fail\n\nclass Far\nacts as: Prices\n\nfunction get\nreturns: Number\ncan fail\n    return load \"https://a.com\"\n\nclass Near\nacts as: Prices\ninput: Number count\nkeep: count\n\nfunction get\nreturns: Number\n    set count to count + 1\n    return count\n",
    );
    assert!(other.starts_with("`get` of Prices changes something in Near"), "{other}");
}
