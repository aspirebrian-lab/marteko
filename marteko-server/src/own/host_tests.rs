//! MartekoDB as a server: who may do what, more apps, and what can go wrong on the way.
//! `database_tests.rs` has what every database does.

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use crate::http::{Request, Response};
use crate::question::{Column, ColumnKind, Question, Table, Value, What};

use super::fake_azure::Azure;
use super::far::{self, Connection};
use super::host::{Asked, Home, Host, Show};
use super::query::Query;
use super::tests::{NOTES, ONLY_TEXT, TEXT, note_table};
use super::wire;

pub(crate) struct Server {
    folder: PathBuf,
    /// Then the data is there, and not in the folder.
    azure: Option<Arc<Azure>>,
    host: Option<Arc<Host>>,
    place: String,
    key: String,
}

/// Every question is "everything in this list".
fn words(words: &str, _: &[(String, marteko::json::Json)], lists: &[super::host::Seen]) -> Result<Asked, String> {
    let list = lists.iter().find(|l| l.name == words).ok_or("no")?;
    let columns: Vec<String> = list.fields.iter().map(|f| f.0.clone()).collect();
    let show = Show::Fields([("id".into(), 0)].into_iter().chain(columns.iter().cloned().zip(1..)).collect());
    Ok(Asked { query: Query { columns, ..Query::new(What::Items, words) }, values: Vec::new(), show })
}

impl Server {
    pub fn start() -> Server {
        Server::start_in(None)
    }

    /// In a folder, and in Azure.
    fn both() -> [Server; 2] {
        [Server::start(), Server::start_in(Some(Azure::start()))]
    }

    fn open(&self) -> Host {
        let home = match &self.azure {
            Some(azure) => Home::Azure(azure.address(), None),
            None => Home::Folder(self.folder.clone(), None),
        };
        Host::open(home, words, None).unwrap()
    }

    fn start_in(azure: Option<Arc<Azure>>) -> Server {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("marteko-host-{}-{next}", std::process::id()));
        let mut server = Server { folder, azure, host: None, place: String::new(), key: String::new() };
        let host = server.open();
        server.key = host.owner(None, false).unwrap().unwrap();
        server.listen(host);
        server
    }

    fn listen(&mut self, host: Host) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        self.place = listener.local_addr().unwrap().to_string();
        let host = Arc::new(host);
        // It is gone when the test is.
        let weak = Arc::downgrade(&host);
        self.host = Some(host);
        crate::http::allow_body(64 << 20);
        std::thread::spawn(move || {
            let gone = || Response::problem(503, "it is gone");
            crate::threads::run(&listener, Box::new(move |r| weak.upgrade().map_or_else(gone, |host| host.respond(r))))
        });
    }

    fn restart(&mut self) {
        self.host = None;
        let host = self.open();
        assert_eq!(host.owner(None, false), Ok(None));
        self.listen(host);
    }

    pub fn address(&self) -> String {
        self.address_of(&self.key)
    }

    fn address_of(&self, key: &str) -> String {
        format!("http://key:{key}@{}", self.place)
    }

    fn app(&self, key: &str) -> Arc<far::Server> {
        Arc::new(far::Server::new(&self.address_of(key)).unwrap())
    }

    /// What the server says when someone with this key sends this.
    fn say(&self, key: &str, method: &str, path: &str, body: &str) -> (u16, String) {
        let mut request = Request::new(method, path, body);
        request.authorization = format!("Bearer {key}");
        let r = self.host.as_ref().unwrap().respond(&request);
        (r.status, String::from_utf8_lossy(&r.body).into_owned())
    }

    fn ask(&self, key: &str, words: &str) -> (u16, String) {
        self.say(key, "POST", "/ask", &format!("{{\"ask\":{}}}", marteko::json::Json::from(words)))
    }

    /// Makes a user, and gives its key.
    fn user(&self, rights: &str) -> String {
        let (status, said) = self.ask(&self.key, &format!("user App\n    key\n{rights}"));
        assert_eq!(status, 200, "{said}");
        said.split('"').find(|t| t.starts_with("mko_")).unwrap_or_default().into()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.host = None;
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

const ALL: Question = Question::new(What::Items, &NOTES[0]);
const COUNT: Question = Question::new(What::Count, &NOTES[0]);
const ADD: Question = Question::new(What::Add, &NOTES[0]);
const UPDATE: Question = Question::new(What::Update, &NOTES[0]);
const REMOVE: Question = Question::new(What::Remove, &NOTES[0]);

fn note(text: &str, stars: i64) -> [Value<'_>; 3] {
    [Value::Null, Value::Text(text.into()), Value::Whole(stars)]
}

fn all(app: &Arc<far::Server>) -> Vec<(i64, String, i64)> {
    let mut found = Vec::new();
    Connection::new(app).ask(&ALL, &[], |r| found.push((r.whole(0), r.text(1).into_owned(), r.whole(2)))).unwrap();
    found
}

#[test]
fn disk_match_uses_the_index_and_checks_every_list() {
    use crate::MatchStep;
    static SOURCE: Table = note_table(&[TEXT, Column { name: "stars", kind: ColumnKind::Whole, optional: false }]);
    static LABELS: Table = Table {
        name: "labels",
        indexes: &[&["stars"]],
        ..note_table(SOURCE.columns)
    };
    const ADD_LABEL: Question = Question::new(What::Add, &LABELS);
    let steps = [MatchStep {
        table: &LABELS, field: "stars", earlier: 0, earlier_field: "stars", optional: true,
    }];
    let mut server = Server::start();
    let owner = server.app(&server.key);
    owner.lists(&[Table { ..SOURCE }, Table { ..LABELS }], Some(&Connection::collecting(&owner))).unwrap();
    let mut c = Connection::new(&owner);
    c.add(&ADD, &note("first", 7)).unwrap();
    c.add(&ADD, &note("missing", 8)).unwrap();
    c.add(&ADD_LABEL, &note("left", 7)).unwrap();
    c.add(&ADD_LABEL, &note("right", 7)).unwrap();
    server.restart();
    let owner = server.app(&server.key);
    let read = || {
        let mut rows = Vec::new();
        let used = Connection::new(&owner).match_rows(&SOURCE, &steps, |row| {
            rows.push((row.whole(0), (!row.is_null(3)).then(|| row.text(4).into_owned())));
        }).unwrap();
        assert!(used);
        rows
    };
    let expected = vec![(1, Some("left".into())), (1, Some("right".into())), (2, None)];
    assert_eq!(read(), expected);
    assert_eq!(read(), expected);
    let chain = [
        MatchStep { table: &LABELS, field: "stars", earlier: 0, earlier_field: "stars", optional: false },
        MatchStep { table: &SOURCE, field: "id", earlier: 1, earlier_field: "id", optional: true },
    ];
    let mut chained = Vec::new();
    assert!(Connection::new(&owner).match_rows(&SOURCE, &chain, |row| {
        chained.push((row.whole(0), row.whole(3), row.whole(6)));
    }).unwrap());
    assert_eq!(chained, [(1, 1, 1), (1, 2, 2)]);
    let mut unit = Connection::new(&owner);
    unit.begin(false).unwrap();
    assert!(unit.match_rows(&SOURCE, &steps, |_| {}).unwrap());
    unit.add(&ADD, &note("uncommitted", 12)).unwrap();
    Connection::new(&owner).add(&ADD_LABEL, &note("changed", 8)).unwrap();
    assert!(unit.commit().unwrap_err().again);
    let key = server.user("    can read notes");
    let denied = Connection::new(&server.app(&key)).match_rows(&SOURCE, &steps, |_| {
        panic!("a denied match returned a row");
    }).unwrap_err();
    assert!(denied.text.contains("can read labels"), "{}", denied.text);
}

#[test]
fn only_what_is_allowed() {
    let server = Server::start();
    let owner = server.app(&server.key);
    let key = server.user("    can read notes\n    can add notes");
    let app = server.app(&key);

    // There is no list yet, and this one cannot make it.
    let no = app.lists(&NOTES, None).unwrap_err().text;
    assert!(no.contains("there is no list `notes` yet") && no.contains("`can change lists`"), "{no}");
    assert_eq!(owner.lists(&NOTES, None).unwrap(), ["notes"]);
    assert!(owner.lists(&NOTES, Some(&Connection::collecting(&owner))).unwrap().is_empty());
    assert!(app.lists(&NOTES, None).unwrap().is_empty());

    let mut c = Connection::new(&app);
    assert_eq!(c.add(&ADD, &note("a", 1)).unwrap(), 1);
    assert_eq!(all(&app), [(1, "a".into(), 1)]);
    let no = c.change(&REMOVE, &[Value::Whole(1)]).unwrap_err().text;
    assert!(no.contains("`App` cannot do this: it needs the right `can remove notes`"), "{no}");
    let mut update = note("b", 1);
    update[0] = Value::Whole(1);
    assert!(c.change(&UPDATE, &update).is_err());

    // Other rights count at once, and the key stays.
    assert_eq!(server.user("    can remove notes"), "");
    assert!(Connection::new(&app).ask(&ALL, &[], |_| {}).unwrap_err().text.contains("can read notes"));
    c.change(&REMOVE, &[Value::Whole(1)]).unwrap();
    assert_eq!(all(&owner), []);
    assert_eq!(server.ask(&server.key, "remove user App"), (200, "{\"removed\":1}".into()));
    assert!(c.change(&REMOVE, &[Value::Whole(1)]).unwrap_err().text.contains("nobody has this key"));
}

#[test]
fn users() {
    let mut server = Server::start();
    let owner = server.key.clone();
    let key = server.user("    can read everything");
    for (key, status) in [(&*key, 403), ("mko_x", 401), ("", 401), ("x.y.z", 401), (&*owner, 200)] {
        assert_eq!(server.say(key, "GET", "/users", "").0, status);
        assert_eq!(server.ask(key, "user Other\n    key").0, status);
    }
    // Also `everything` is not what the server keeps for itself.
    assert_eq!(server.ask(&key, "marteko:users").0, 400);
    let mut query = Vec::new();
    Query { columns: vec!["key".into()], ..Query::new(What::Items, "marteko:users") }.write(&mut query);
    let mut body = wire::head(0, false, [0; 16], 0, false);
    body.push(wire::ASK);
    super::record::number(&mut body, query.len() as u64);
    body.extend(query);
    body.push(0);
    for key in [&key, &owner] {
        let mut request = Request::new("POST", wire::UNIT, "");
        (request.body, request.authorization) = (body.clone(), format!("Bearer {key}"));
        let r = server.host.as_ref().unwrap().respond(&request);
        assert!(r.status == 400 && String::from_utf8_lossy(&r.body).contains("there is no list"));
    }

    let (_, said) = server.say(&owner, "GET", "/users", "");
    assert!(said.contains("user App\\n    key\\n    can read everything") && !said.contains("mko_"), "{said}");
    assert!(server.ask(&owner, "remove user Owner").1.contains("nobody can change the users"));
    assert!(server.ask(&owner, "user Owner\n    key\n    can read everything").1.contains("nobody can change the users"));
    assert_eq!(server.say(&owner, "GET", "/health", "").0, 200);
    server.restart();
    assert_eq!(server.say(&owner, "GET", "/users", "").0, 200);

    // Nobody has the key any more.
    let host = server.host.as_ref().unwrap();
    let new = host.owner(None, true).unwrap().unwrap();
    assert_eq!((server.say(&owner, "GET", "/users", "").0, server.say(&new, "GET", "/users", "").0), (401, 200));
    let id = "11111111-2222-3333-4444-555555555555";
    assert_eq!(host.owner(Some(id), false), Ok(None));
    assert!(server.say(&new, "GET", "/users", "").1.contains(id));
    assert!(host.owner(Some("me"), false).is_err());
}

#[test]
fn more_apps_with_their_own_fields() {
    const PRICE: Column = Column { name: "price", kind: ColumnKind::Whole, optional: false };
    const PRICE_TEXT: Column = Column { name: "price", kind: ColumnKind::Text, optional: false };
    static PRICES: [Table; 1] = [note_table(&[PRICE, TEXT])];
    static WRONG: [Table; 1] = [note_table(&[PRICE_TEXT, TEXT])];
    const ADD_PRICE: Question = Question::new(What::Add, &PRICES[0]);
    const ADD_TEXT: Question = Question::new(What::Add, &ONLY_TEXT[0]);
    const PRICED: Question = Question::new(What::Items, &PRICES[0]);

    let mut server = Server::start();
    let app = server.app(&server.key);
    let start = |app: &Arc<far::Server>, tables: &[Table]| {
        if !app.lists(tables, None).unwrap().is_empty() {
            app.lists(tables, Some(&Connection::collecting(app))).unwrap();
        }
    };
    start(&app, &NOTES);
    let mut c = Connection::new(&app);
    c.add(&ADD, &note("a", 1)).unwrap();
    start(&app, &PRICES);
    c.add(&ADD_PRICE, &[Value::Null, Value::Whole(5), Value::Text("b".into())]).unwrap();
    start(&app, &ONLY_TEXT);
    c.add(&ADD_TEXT, &[Value::Null, Value::Text("c".into())]).unwrap();
    for _ in 0..2 {
        let app = server.app(&server.key);
        // Nothing is different for who started first.
        assert_eq!(all(&app), [(1, "a".into(), 1), (2, "b".into(), 0), (3, "c".into(), 0)]);
        let mut prices = Vec::new();
        Connection::new(&app).ask(&PRICED, &[], |r| prices.push((r.whole(1), r.text(2).into_owned()))).unwrap();
        assert_eq!(prices, [(0, "a".into()), (5, "b".into()), (0, "c".into())]);
        assert!(app.lists(&WRONG, None).unwrap_err().text.contains("was stored as another type"));
        server.restart();
    }
    // It remembers how they search.
    let host = server.host.as_ref().unwrap();
    let searches = super::Connection::new(&host.store()).with_state(|s| s.lists.iter().find(|l| l.shape.name == "notes").unwrap().searches.len());
    assert_eq!(searches, 1);
    let (_, said) = server.ask(&server.key, "notes");
    assert_eq!(said, r#"[{"id":1,"text":"a","stars":1,"price":0},{"id":2,"text":"b","stars":null,"price":5},{"id":3,"text":"c","stars":null,"price":0}]"#);
    assert_eq!(server.say(&server.key, "GET", "/lists", "").1, r#"{"notes":{"text":"Text","stars":"optional Whole Number","price":"Whole Number"}}"#);
}

#[test]
fn a_unit_sees_one_moment() {
    Server::both().into_iter().for_each(a_unit_sees_one_moment_in);
}

fn a_unit_sees_one_moment_in(server: Server) {
    let app = server.app(&server.key);
    app.lists(&NOTES, Some(&Connection::collecting(&app))).unwrap();
    let other = &mut Connection::new(&app);
    let count = |c: &mut Connection| {
        let mut count = 0;
        c.ask(&COUNT, &[], |r| count = r.whole(0)).map(|()| count)
    };

    let mut c = Connection::new(&app);
    c.begin(false).unwrap();
    assert_eq!(count(&mut c).unwrap(), 0);
    assert_eq!(c.add(&ADD, &note("a", 1)).unwrap(), 1);
    // Only this unit sees it.
    assert_eq!((count(&mut c).unwrap(), count(other).unwrap()), (1, 0));
    // The id 1 is taken.
    assert_eq!(other.add(&ADD, &note("b", 1)).unwrap(), 2);
    let trouble = c.commit().unwrap_err();
    assert!(trouble.again && trouble.waited, "{trouble:?}");
    c.rollback().unwrap();

    c.begin(true).unwrap();
    assert_eq!(count(&mut c).unwrap(), 1);
    c.save(1).unwrap();
    c.add(&ADD, &note("no", 1)).unwrap();
    assert_eq!(count(&mut c).unwrap(), 2);
    c.undo(1).unwrap();
    c.add(&ADD, &note("c", 1)).unwrap();
    // Something else that gives the same answer is no reason to start again.
    let mut same = note("b2", 2);
    same[0] = Value::Whole(2);
    other.change(&UPDATE, &same).unwrap();
    c.commit().unwrap();
    assert_eq!(all(&app).iter().map(|n| n.1.as_str()).collect::<Vec<_>>(), ["b2", "c"]);
}

#[test]
fn a_unit_never_happens_twice() {
    Server::both().into_iter().for_each(a_unit_never_happens_twice_in);
}

fn a_unit_never_happens_twice_in(mut server: Server) {
    let app = server.app(&server.key);
    app.lists(&NOTES, Some(&Connection::collecting(&app))).unwrap();
    let body = |number: u64, again: bool| {
        let mut body = wire::head(number, again, [7; 16], 0, true);
        let mut query = Vec::new();
        Query::from(&ADD).write(&mut query);
        body.push(wire::ADD);
        super::record::number(&mut body, query.len() as u64);
        body.extend(query);
        wire::values(&mut body, note("a", 1).iter().map(super::View::given));
        body
    };
    let send = |server: &Server, body: &[u8]| {
        let mut request = Request::new("POST", wire::UNIT, "");
        (request.body, request.authorization) = (body.to_vec(), format!("Bearer {}", server.key));
        let r = server.host.as_ref().unwrap().respond(&request);
        (r.status, r.body)
    };
    let first = send(&server, &body(0, false));
    let number = u64::from_le_bytes(*first.1.first_chunk().unwrap());
    assert_eq!(first.0, 200);
    assert_eq!(send(&server, &body(number, true)), first);
    assert_eq!(all(&app).len(), 1);
    server.restart();
    assert_eq!(send(&server, &body(number, true)).0, 500);
    assert_eq!(all(&server.app(&server.key)).len(), 1);
}

#[test]
fn anything_can_come_in() {
    let server = Server::start();
    let app = server.app(&server.key);
    app.lists(&NOTES, Some(&Connection::collecting(&app))).unwrap();
    let good = {
        let mut body = wire::head(0, false, [1; 16], 0, false);
        for (kind, q, values) in [(wire::ADD, &ADD, Vec::from(note("a", 1))), (wire::ASK, &ALL, Vec::new())] {
            let mut query = Vec::new();
            Query::from(q).write(&mut query);
            body.push(kind);
            super::record::number(&mut body, query.len() as u64);
            body.extend(query);
            wire::values(&mut body, values.iter().map(super::View::given));
        }
        body
    };
    let mut request = Request::new("POST", wire::UNIT, "");
    request.authorization = format!("Bearer {}", server.key);
    let host = server.host.as_ref().unwrap();
    for path in [wire::UNIT, wire::LISTS, wire::IDS] {
        request.path = path.into();
        for at in 0..good.len() {
            for byte in [0, 1, 2, 4, 5, 0x7F, 0xFF] {
                request.body = good.clone();
                request.body[at] = byte;
                assert_ne!(host.respond(&request).status, 503);
            }
            request.body = good[..at].to_vec();
            host.respond(&request);
        }
    }
    // Values that do not fit are not stored.
    let mut c = Connection::new(&app);
    let wrong: [(&[Value], &str); 4] = [
        (&[Value::Null, Value::Whole(1), Value::Null], "another type"),
        (&[Value::Null, Value::Null, Value::Null], "needs a value"),
        (&[Value::Null, Value::Text("".into())], "needs 3 values"),
        (&[Value::Null, Value::Text("".into()), Value::Real(1.0)], "another type"),
    ];
    for (values, part) in wrong {
        let e = c.add(&ADD, values).unwrap_err().text;
        assert!(e.contains(part), "{e}");
    }
}

#[test]
fn lists_change_while_others_work() {
    Server::both().into_iter().for_each(lists_change_while_others_work_in);
}

fn lists_change_while_others_work_in(server: Server) {
    let app = server.app(&server.key);
    app.lists(&NOTES, Some(&Connection::collecting(&app))).unwrap();
    let go = Barrier::new(5);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                go.wait();
                let mut c = Connection::new(&app);
                for i in 0..100 {
                    c.add(&ADD, &note("a", i)).unwrap();
                }
            });
        }
        go.wait();
        for name in ["b", "c", "d", "e"] {
            let columns: &'static [Column] = Box::leak(Box::new([TEXT, Column { name, kind: ColumnKind::Whole, optional: false }]));
            let table = [note_table(columns)];
            app.lists(&table, None).unwrap();
        }
    });
    let ids: Vec<i64> = all(&app).iter().map(|n| n.0).collect();
    assert_eq!(ids, (1..=400).collect::<Vec<_>>());
}

#[test]
fn a_copy_over_the_network() {
    Server::both().into_iter().for_each(a_copy_over_the_network_in);
}

fn a_copy_over_the_network_in(server: Server) {
    use super::backup::{Place, to_folder};
    let app = server.app(&server.key);
    app.lists(&NOTES, Some(&Connection::collecting(&app))).unwrap();
    let mut c = Connection::new(&app);
    c.begin(false).unwrap();
    // More than one piece.
    let long = "x".repeat(2000);
    for n in 0..3000 {
        c.add(&ADD, &note(&long, n)).unwrap();
    }
    c.commit().unwrap();
    drop(c);
    let before = all(&app);
    let reader = server.user("    can read everything");

    assert!(server.app(&reader).backup().next().unwrap().unwrap_err().contains("`can make backups`"));
    let (_, said) = server.ask(&server.key, "user Keeper
    key
    can make backups");
    let keeper = said.split('"').find(|t| t.starts_with("mko_")).unwrap().to_string();
    let mut pieces = Vec::new();
    for piece in server.app(&keeper).backup() {
        pieces.push(piece.unwrap());
        // Others go on, also with other lists.
        app.lists(&[note_table(&[TEXT]), Table { name: "more", ..note_table(&[TEXT]) }], Some(&Connection::collecting(&app))).unwrap();
        Connection::new(&app).add(&ADD, &note("later", 1)).unwrap();
    }

    assert!(pieces.len() > 3, "{}", pieces.len());
    let mut copy = Server::start();
    copy.host = None;
    let file = copy.folder.with_extension("backup");
    std::fs::write(&file, pieces.concat()).unwrap();
    let old = to_folder(&Place::File(file.clone()), &copy.folder).unwrap().old.unwrap();
    copy.restart();
    // The users came along, and not the ones of the old server.
    assert_eq!(copy.say(&copy.key, "GET", "/lists", "").0, 401);
    assert!(all(&copy.app(&server.key)) == before);
    assert_eq!(copy.say(&reader, "GET", "/lists", "").0, 200);
    std::fs::remove_dir_all(old).unwrap();
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_piece_that_gets_lost() {
    let server = Server::start();
    let ask = |key: &str, body: &[u8]| {
        let mut request = Request::new("POST", wire::BACKUP, "");
        request.body = body.to_vec();
        request.authorization = format!("Bearer {key}");
        let r = server.host.as_ref().unwrap().respond(&request);
        (r.status, r.body)
    };
    let (_, first) = ask(&server.key, b"");
    let piece = |number: u64| [&first[..16], &number.to_le_bytes()].concat();
    let second = ask(&server.key, &piece(1));
    assert_eq!(ask(&server.key, &piece(1)), second);
    assert_eq!(ask(&server.key, &piece(3)).0, 400);
    let other = server.user("    can make backups");
    for (key, body) in [(&other, piece(2)), (&server.key, vec![1; 24]), (&server.key, vec![1]), (&server.key, piece(u64::MAX))] {
        assert_eq!(ask(key, &body).0, 400);
    }
}
