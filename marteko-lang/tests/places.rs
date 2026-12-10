//! `database ShopData` in `app.settings`: where the database is.

mod common;

use marteko_lang::analysis::analyze;
use common::{Running, error_in, files, run};
use std::process::Command;

const APP: &str = "server Shop
type Pen
    Id id
    Text name
    Number sold
database ShopData
    List of Pen pens
answer load \"/pens\"
uses: ShopData
returns: List of Pen
    return pens
";


/// The error for this `app.settings`.
fn wrong(settings: &str) -> String {
    error_in(&[("app.mko", APP), ("app.settings", settings)])
}

/// The error for the place of the database.
fn place(place: &str) -> String {
    wrong(&format!("database ShopData = {place}\n"))
}

#[track_caller]
fn says(said: String, part: &str) {
    assert!(said.contains(part), "{said}");
}

#[test]
fn rules() {
    says(place("postgress"), "did you mean `postgres`?");
    says(place("mysql"), "Marteko does not know mysql yet");
    says(place("mongodbb"), "did you mean `mongodb`?");
    says(place("sql"), "write `sql server`, also for Azure SQL");
    says(place("5"), "it can be `sqlite`, `postgres`, `sql server`, `mongodb` or `marteko`");
    says(place("sqlite \"shop.db\""), "SQLite has no address");
    says(place("postgres 5"), "this is not a Text");
    says(place("martekot"), "did you mean `marteko`?");
    says(place("marteko 5"), "expected `azure`, an address or nothing here");
    says(place("marteko \"shop.data\""), "this is not the address of a MartekoDB server");
    says(place("marteko \"https://shopdata.example.com\""), "this does not say how the app logs in");
    says(place("marteko \"https://shop.blob.core.windows.net/data\""), "write `azure` before it");
    let key = place("marteko \"https://key:mko_hunter2@shopdata.example.com\"");
    says(key.clone(), "there is a key in this address");
    assert!(!key.contains("hunter2"), "{key}");
    says(place("marteko s3 \"https://a.s3.amazonaws.com\""), "in a folder or in Azure only, for now");
    says(place("marteko azure"), "expected the address here");
    says(place("marteko azure \"https://shop.blob.core.windows.net\""), "this is not the address of a container");
    let key = place("marteko azure \"https://shop.blob.core.windows.net/data?sv=1&sig=hunter2\"");
    says(key.clone(), "there is a key in this address");
    assert!(!key.contains("hunter2"), "{key}");
    says(place("postgres secret \"a_b\""), "this cannot be the name of a secret");
    for address in ["postgres://me:hunter2@host/shop", "Server=a;User Id=me;Password=hunter2", "Server=a;PWD = x", "mongodb+srv://me:hunter2@a.mongodb.net/shop"] {
        let said = place(&format!("postgres \"{address}\""));
        says(said.clone(), "there is a password in this address");
        assert!(!said.contains("hunter2"), "{said}");
    }
    says(wrong("database ShopData\n"), "where is ShopData? | write `database ShopData = sqlite`");
    says(wrong("environments: dev, prd\ndatabase ShopData\n    dev = sqlite\n"), "where is ShopData for prd?");
    says(wrong("environments: dev, prd\ndatabase ShopData\n    prod = sqlite\n"), "did you mean `prd`?");
    says(wrong("database Other = sqlite\n"), "there is no database `Other` | the database of this server is called `ShopData`");
    says(wrong("database shop = sqlite\n"), "expected the name of the database here");
    says(wrong("database ShopData = sqlite\ndatabase ShopData = sqlite\n"), "the place of ShopData is here already");
    says(wrong("database ShopData\n    List of Pen pens\n"), "its lists belong in a .mko file");
    let none = "server Shop\nanswer load \"/x\"\nreturns: Number\n    return 1\n";
    says(error_in(&[("app.mko", none), ("app.settings", "database ShopData = sqlite\n")]), "describe it in a .mko file first");
    let local = |text: &str| {
        error_in(&[("app.mko", APP), ("app.settings", "database ShopData = postgres\n"), ("app.local.settings", text)])
    };
    says(local("ShopData\n    adress = \"a\"\n"), "write `address = \"...\"`");
    says(local("ShopData\n    address = 5\n"), "this is not a Text");
}

#[test]
fn every_environment_has_its_own_place() {
    let settings = "environments: dev, tst, prd\ndatabase ShopData\n    dev = sqlite\n    tst = postgres \"postgres://host/shop\"\n    prd = sql server secret \"shop\"\n";

    let compiled = marteko_lang::compile_app(&files(&[("app.mko", APP), ("app.settings", settings)])).unwrap();

    assert!(compiled.file && compiled.postgres && compiled.sqlserver && compiled.secrets);
    let part = r#"database("ShopData", &[(None, ::marteko_server::Setting::Outside), (Some(::marteko_server::Place::Postgres), ::marteko_server::Setting::Is("postgres://host/shop")), (Some(::marteko_server::Place::SqlServer), ::marteko_server::Setting::Secret("shop"))])"#;
    assert!(compiled.rust.contains(part), "{}", compiled.rust);

    // One place, and the address of somebody's own computer.
    let local = "ShopData\n    address = \"postgres://me:hunter2@localhost/shop\"\n";
    let list = files(&[("app.mko", APP), ("app.settings", "database ShopData = postgres\n"), ("app.local.settings", local)]);
    let compiled = marteko_lang::compile_app(&list).unwrap();
    assert!(!compiled.file && compiled.postgres && !compiled.sqlserver && !compiled.secrets);
    assert_eq!(compiled.local_settings[0].0, "ShopData__address");
    assert!(!compiled.rust.contains("hunter2"));

    let compiled = marteko_lang::compile_app(&files(&[("app.mko", APP), ("app.settings", "database ShopData = mongodb\n")])).unwrap();
    assert!(compiled.mongodb && compiled.rust.contains("::marteko_server::Place::MongoDb"));

    // MartekoDB, here and in the cloud.
    let own = "environments: dev, tst, prd\ndatabase ShopData\n    dev = marteko\n    tst = marteko azure secret \"shop\"\n    prd = marteko azure \"https://shop.blob.core.windows.net/data\"\n";
    let compiled = marteko_lang::compile_app(&files(&[("app.mko", APP), ("app.settings", own)])).unwrap();
    assert!(compiled.file && compiled.own && compiled.own_azure && compiled.secrets);
    let part = r#"&[(Some(|_| ::marteko_server::Place::Marteko(None)), ::marteko_server::Setting::Is("")), (Some(|address| ::marteko_server::Place::MartekoAzure(address, None)), ::marteko_server::Setting::Secret("shop")), (Some(|address| ::marteko_server::Place::MartekoAzure(address, None)), ::marteko_server::Setting::Is("https://shop.blob.core.windows.net/data"))]"#;
    assert!(compiled.rust.contains(part), "{}", compiled.rust);

    // And as a server of its own.
    let far = "environments: tst, prd\ndatabase ShopData\n    tst = marteko secret \"shop\"\n    prd = marteko \"https://shopdata.example.com?app=1\"\n";
    let compiled = marteko_lang::compile_app(&files(&[("app.mko", APP), ("app.settings", far)])).unwrap();
    assert!(compiled.own_far && compiled.secrets && !compiled.file && !compiled.own && !compiled.own_azure);
    let part = r#"&[(Some(::marteko_server::Place::MartekoFar), ::marteko_server::Setting::Secret("shop")), (Some(::marteko_server::Place::MartekoFar), ::marteko_server::Setting::Is("https://shopdata.example.com?app=1"))]"#;
    assert!(compiled.rust.contains(part), "{}", compiled.rust);

    // Without a place it is a file.
    let compiled = marteko_lang::compile_app(&files(&[("app.mko", APP)])).unwrap();
    assert!(compiled.file && !compiled.postgres && !compiled.sqlserver);
}

/// `memory at most:`, below the place that it is about.
#[test]
fn memory() {
    let rust = |settings: &str| marteko_lang::compile_app(&files(&[("app.mko", APP), ("app.settings", settings)])).unwrap().rust;
    let sizes = |settings: &str| -> Vec<String> {
        let rust = rust(settings);
        rust.split("Place::Marteko(").skip(1).map(|r| r[..r.find("))").unwrap() + 1].to_string()).collect()
    };
    assert_eq!(sizes("database ShopData = marteko
    memory at most: 500 MB
"), ["Some(500)"]);
    let each = "environments: dev, memory, prd
database ShopData = marteko
    memory at most: 2 GB
    memory = marteko
        memory at most: 16 MB
    prd = sqlite
";
    assert_eq!(sizes(each), ["Some(2048)", "Some(16)"]);

    let below = |kind: &str, line: &str| place(&format!("{kind}
    {line}"));
    says(below("marteko", "memory at most: 15 MB"), "from 16 MB to 10000 GB");
    says(below("marteko", "memory at most: 99999999999999 GB"), "from 16 MB to 10000 GB");
    says(below("marteko", "memory at most: 500"), "expected `MB` or `GB` here");
    says(below("marteko", "memory at most: much"), "expected a whole number here");
    says(below("marteko", "memory at most 500 MB"), "write it like `memory at most: 500 MB`");
    says(below("marteko", "memory at most: 500 MB
    memory at most: 1 GB"), "the memory is here twice");
    says(below("postgres", "memory at most: 500 MB"), "this database has its own memory");
    let azure = rust("database ShopData = marteko azure \"https://a.net/b\"\n    memory at most: 500 MB\n");
    assert!(azure.contains("Place::MartekoAzure(address, None)") && azure.contains("database_with_memory(\"ShopData\"") && azure.contains("&[Some(500)]"), "{azure}");
    says(wrong("environments: dev, prd
database ShopData
    memory at most: 500 MB
    dev = marteko
"), "there is no environment `memory`");
}

/// `backup:` and `keep:`, also below the place.
#[test]
fn backups() {
    let compiled = |settings: &str| marteko_lang::compile_app(&files(&[("app.mko", APP), ("app.settings", settings)])).unwrap();
    let one = compiled("database ShopData = marteko\n    backup: every day at 03:05 to \"D:/backups\"\n    memory at most: 500 MB\n    keep: 7 days\n");
    let part = r#"backups("ShopData", &[Some((::marteko_server::When::At(11100), ::marteko_server::Setting::Is("D:/backups"), Some(7)))])"#;
    assert!(one.rust.contains(part) && one.rust.contains(".keep_backups(\"ShopData\", ") && !one.own_azure, "{}", one.rust);
    let each = "environments: backup, keep, prd\ndatabase ShopData\n    backup = sqlite\n    keep = marteko\n        backup: every 6 hours to azure secret \"copies\"\n    prd = marteko azure \"https://a.net/b\"\n        backup: every day to azure \"https://a.net/c\"\n        keep: 1 day\n";
    let each = compiled(each);
    let part = r#"&[None, Some((::marteko_server::When::Every(21600), ::marteko_server::Setting::Secret("copies"), None)), Some((::marteko_server::When::Every(86400), ::marteko_server::Setting::Is("https://a.net/c"), Some(1)))])"#;
    assert!(each.rust.contains(part) && each.own_azure && each.secrets, "{}", each.rust);
    let none = compiled("database ShopData = marteko\n");
    assert!(none.rust.contains("::marteko_server::tool(\"ShopData\"") && !none.rust.contains("backups"), "{}", none.rust);

    let below = |kind: &str, line: &str| place(&format!("{kind}\n    {line}"));
    const DAY: &str = "backup: every day at 03:00 to \"a\"";
    says(below("postgres", DAY), "this database has its own backups");
    says(below("sqlite", DAY), "this database has its own backups");
    says(below("marteko \"https://a.net?app=1\"", DAY), "makes its own backups | remove this line, and set MARTEKO_BACKUP");
    says(below("marteko", "keep: 7 days"), "there is none");
    says(below("marteko", &format!("{DAY}\n    {DAY}")), "the backup is here twice");
    says(below("marteko", &format!("{DAY}\n    keep: 7 days\n    keep: 7 days")), "`keep:` is here twice");
    for (keep, message) in [("0 days", "from 1 to 100000"), ("7", "expected `days`"), ("1 days", "expected `day` here"), ("7 weeks", "expected `days`")] {
        says(below("marteko", &format!("{DAY}\n    keep: {keep}")), message);
    }
    let backup = |words: &str| below("marteko", &format!("backup: {words}"));
    says(backup("day at 03:00 to \"a\""), "backup: every day at 03:00 to \"D:/backups\"");
    says(backup("every day at 25:00 to \"a\""), "expected a time here");
    says(backup("every 10 seconds to \"a\""), "one backup in a minute");
    says(backup("every day at 03:00"), "expected `to`");
    says(backup("every day at 03:00 to"), "expected a text in quotes");
    says(backup("every day at 03:00 to \"\""), "this folder has no name");
    says(backup("every day at 03:00 to \"https://a.net/b\""), "this is not a folder");
    says(backup("every day at 03:00 to azure \"https://a.net\""), "not the address of a container | write `backup: every day at 03:00 to azure");
    let key = backup("every day at 03:00 to azure \"https://a.net/b?sig=hunter2\"");
    assert!(!key.contains("hunter2"), "{key}");
    says(key, "there is a key in this address");
}

const COUNTER: &str = "class Counter
input: Number size
keep: size
function more
    set size to size + 1
";

/// A database on another computer takes longer, and can ask for everything again.
#[test]
fn memory_and_a_far_database() {
    let app = |code: &str| format!("{APP}one for everyone: Counter with size 0\n{code}");
    let both = app("answer post \"/x\"\nuses: ShopData, Counter counter\n    add new Pen with name \"a\", sold 0 to pens\n    in counter more\n");
    let begins = |settings: &str| {
        let list = files(&[("app.mko", &both), ("counter.mko", COUNTER), ("app.settings", settings)]);
        let rust = marteko_lang::compile_files(&list).unwrap_or_else(|e| panic!("{e:?}"));
        (rust.matches(".begin()").count(), rust.matches(".begin_once()").count())
    };
    assert_eq!(begins("database ShopData = sqlite\n"), (1, 0));
    assert_eq!(begins("database ShopData = postgres\n"), (0, 1));
    assert_eq!(begins("database ShopData = marteko\n"), (1, 0));
    assert_eq!(begins("database ShopData = marteko azure\"https://a.net/b\"\n"), (0, 1));

    let locked = COUNTER.replace("keep:", "uses: ShopData\nkeep:").replace("size + 1", "count of pens");
    let list = |settings: &'static str| [("app.mko", both.clone()), ("counter.mko", locked.clone()), ("app.settings", settings.to_string())];
    let near = list("database ShopData = sqlite\n");
    let near = near.each_ref().map(|(n, t)| (*n, t.as_str()));
    assert_eq!(analyze(files(&near)).error, None);
    let far = list("database ShopData = postgres\n");
    let far = far.each_ref().map(|(n, t)| (*n, t.as_str()));
    says(error_in(&far), "a database on another computer");
}

#[test]
fn tests_need_no_server() {
    let test = "test \"it adds\"\nuses: ShopData\n    act\n        add new Pen with name \"a\", sold 1 to pens\n    assert\n        count of pens is 1\n";
    let list = [("app.mko", APP), ("tests.mko", test), ("app.settings", "database ShopData = postgres secret \"x\"\n")];

    let (said, code) = run("places", &list);

    assert_eq!(code, 0, "{said}");
}

/// MongoDB has to know where units look for more than one item by its id.
#[test]
fn lists_where_units_search() {
    let searched = |code: &str| {
        let rust = marteko_lang::compile_files(&files(&[("app.mko", &format!("{APP}{code}"))])).unwrap_or_else(|e| panic!("{e:?}"));
        rust.contains("searched: true")
    };
    let find = |cond: &str| {
        format!("answer post \"/x\"\ninput: Id wanted\nuses: ShopData\n    Pen pen = find in pens where {cond}\n        if nothing\n            return\n    remove pen from pens\n")
    };

    assert!(!searched(""));
    assert!(!searched("answer post \"/x\"\nuses: ShopData\n    add new Pen with name \"a\", sold 1 to pens\n"));
    assert!(!searched(&find("id is wanted")));
    assert!(!searched(&find("wanted is id and sold is 3")));
    assert!(searched(&find("id is wanted or sold is 3")));
    assert!(searched(&find("name is \"a\"")));
    assert!(searched("answer post \"/x\"\nuses: ShopData\n    if count of pens is 0\n        add new Pen with name \"a\", sold 1 to pens\n"));
    // Through a class that only looks.
    let class = "class Pens\nuses: ShopData\nfunction many\nreturns: Number\n    return count of pens\n";
    let app = format!("{APP}one per request: Pens\nanswer post \"/x\"\nuses: ShopData, Pens all\n    add new Pen with name \"a\", sold many of all to pens\n");
    let rust = marteko_lang::compile_files(&files(&[("app.mko", &app), ("pens.mko", class)])).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(rust.contains("searched: true"));
}

/// In a real database. `MARTEKO_TEST_POSTGRES`, `MARTEKO_TEST_SQLSERVER` and `MARTEKO_TEST_MONGODB`
/// say where it is.
fn in_a_real_one(kind: &str, outside: &str) {
    if let Ok(address) = std::env::var(outside) {
        many_visitors(kind, Some(&address));
    }
}

fn many_visitors(kind: &str, address: Option<&str>) {
    let pens = format!("pens_{}", std::process::id());
    let code = "answer post \"/sell/{wanted}\"
input: Text wanted
uses: ShopData
returns: Pen
    Pen pen = find in pens where name is wanted
        if nothing
            Pen made = new Pen with name wanted, sold 1
            add made to pens
            return made
    set sold of pen to sold of pen + 1
    update pen in pens
    return pen
answer post \"/break\"
uses: ShopData
    Pen pen = new Pen with name \"gone\", sold 0
    add pen to pens
    Pen twice = new Pen with name \"twice\", sold 0, id id of pen
    add twice to pens
answer load \"/big\"
input: Number size
uses: ShopData
returns: List of Pen
    List of Pen found =
        from pens
        where sold is at least size
        sort by name, z to a
        take 2
    return found
";
    let code = format!("{APP}{code}").replace("pens", &pens).replace(&format!("/{pens}"), "/pens");
    let settings = format!("database ShopData = {kind}\n");
    let exe = Running::build(&kind.replace(' ', "-"), &files(&[("app.mko", &code), ("app.settings", &settings)]));
    let data = std::env::temp_dir().join(format!("marteko-places-{pens}"));
    std::fs::create_dir_all(&data).unwrap();

    // Without an address it says what is missing.
    if address.is_some() {
        let out = Command::new(&exe).env_remove("ShopData__address").output().unwrap();
        let said = String::from_utf8(out.stderr).unwrap();
        assert!(said.contains("address of ShopData") && said.contains("ShopData__address"), "{said}");
    }

    let outside: Vec<(&str, &str)> = address.iter().map(|a| ("ShopData__address", *a)).collect();
    let server = Running::launch_with(&exe, &data, &outside);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for i in 0..20 {
                    let said = server.ask("POST", ["/sell/red", "/sell/blue"][i % 2], "");
                    assert!(said.starts_with("200 "), "{said}");
                }
            });
        }
    });
    assert!(server.ask("POST", "/break", "").starts_with("500 "));
    drop(server);

    let server = Running::launch_with(&exe, &data, &outside);
    let all = server.ask("GET", "/pens", "");
    assert_eq!((all.matches("\"sold\":80").count(), all.matches("\"id\"").count()), (2, 2), "{all}");
    assert!(server.ask("GET", "/big?size=80", "").find("red") < server.ask("GET", "/big?size=80", "").find("blue"));
    assert_eq!(server.ask("GET", "/big?size=81", ""), "200 []");
}

#[test]
fn in_marteko_itself() {
    many_visitors("marteko", None);
}

#[test]
fn in_postgres() {
    in_a_real_one("postgres", "MARTEKO_TEST_POSTGRES");
}

#[test]
fn in_sql_server() {
    in_a_real_one("sql server", "MARTEKO_TEST_SQLSERVER");
}

#[test]
fn in_mongodb() {
    in_a_real_one("mongodb", "MARTEKO_TEST_MONGODB");
}
