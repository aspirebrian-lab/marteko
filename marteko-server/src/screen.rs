//! `marteko data`: a page to look at the data, and to ask something in the Marteko language.
//!
//! Only this computer can reach it, and it only answers whoever has the key that is in the
//! address. So another website in the same browser gets nothing. What changes something happens
//! after a second click.

use std::collections::HashMap;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use marteko::json::{self, Json};

use crate::database::{Database, MAX_TRIES};
use crate::http::{Request, Response};
use crate::link::Link;
use crate::login::random;
use crate::own::door::{Answer, Folder};
use crate::own::query::{Asked, Query, Seen, Show, Term, Want, Words};
use crate::own::wire::kind_name;
use crate::place::Place;
use crate::sql::Dialect;
use crate::question::{ColumnKind, Compare, Most, Question, Side, Table, Test, Value, What};

const PAGE: &str = include_str!("screen.html");
/// More rows than this are too much for a page.
const ROWS: i64 = 1000;

pub(crate) enum Source {
    /// The app can use it at the same time.
    Folder(Folder),
    Database(Database),
}

pub(crate) struct Screen {
    name: String,
    lists: &'static [Table],
    words: Words,
    source: Mutex<Source>,
    /// The questions that another kind of database got. It keeps how to ask them.
    questions: Mutex<HashMap<String, &'static Question>>,
}

/// Opens the page, and answers it until someone stops the program.
pub fn screen(name: &str, lists: &'static [Table], place: &Place, words: Words) -> Result<(), String> {
    let screen = Screen::open(name, lists, place, words)?;
    let key: String = random::<32>().iter().map(|b| format!("{b:02x}")).collect();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    // What is behind the # never leaves the browser.
    let address = format!("http://127.0.0.1:{port}/#{key}");
    println!("The data of {name}, only for you and only on this computer:\n\n  {address}\n\nPress Ctrl+C to stop.");
    if std::env::var("MARTEKO_BROWSER").is_ok_and(|b| b == "off") || !open_browser(&address) {
        println!("Open that address in a browser.");
    }
    crate::http::run_on(&listener, Box::new(move |request| screen.respond(request, &key)))
}

fn open_browser(address: &str) -> bool {
    let mut command = if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" })
    };
    let quiet = std::process::Stdio::null;
    command.arg(address).stdin(quiet()).stdout(quiet()).stderr(quiet()).spawn().is_ok()
}

impl Screen {
    /// Nothing in the database changes: not how it looks, and there are no first items.
    fn open(name: &str, lists: &'static [Table], place: &Place, words: Words) -> Result<Screen, String> {
        let source = match place {
            Place::Marteko(_) => Source::Folder(Folder::new(&crate::database::own_folder(name))?),
            place => {
                #[cfg(feature = "own-azure")]
                if let Place::MartekoAzure(address, _) = place {
                    crate::own::backup::is_in_azure(address, name)?;
                }
                crate::tool::is_there(name, place)?;
                Source::Database(Database::open(name, &[], place))
            }
        };
        Ok(Screen::new(name, lists, words, source))
    }

    pub(crate) fn new(name: &str, lists: &'static [Table], words: Words, source: Source) -> Screen {
        Screen { name: name.into(), lists, words, source: Mutex::new(source), questions: Mutex::default() }
    }

    pub(crate) fn respond(&self, request: &Request, key: &str) -> Response {
        if request.reads() && request.path == "/" {
            return Response::html(PAGE);
        }
        let given = request.authorization.strip_prefix("Bearer ").unwrap_or_default();
        if !crate::Secret::new(key).fits(given) {
            return Response::problem(401, "this page is too old: open the address that `marteko data` shows");
        }
        let done = match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/lists") => Ok(self.show_lists()),
            ("POST", "/ask") => self.asked(&request.body),
            _ => return Response::problem(404, "there is nothing here"),
        };
        done.map_or_else(|e| Response::problem(400, &e), |json| Response::json(200, json.to_string()))
    }

    fn seen(&self) -> Vec<Seen> {
        let fields = |l: &Table| l.columns.iter().map(|c| (c.name.into(), c.kind, c.optional)).collect();
        self.lists.iter().map(|l| Seen { name: l.name.into(), fields: fields(l) }).collect()
    }

    fn show_lists(&self) -> Json {
        let lists = self.lists.iter().map(|list| {
            let fields = list.columns.iter().map(|c| {
                let kind = format!("{}{}", if c.optional { "optional " } else { "" }, kind_name(c.kind));
                Json::object([("name", Json::from(c.name)), ("kind", Json::from(kind.as_str()))])
            });
            let count = self.ask(&Query::new(What::Count, list.name), &[]).map(|a| whole(&a));
            Json::object([
                ("name", Json::from(list.name)),
                ("fields", Json::Array(fields.collect())),
                // A list that the database does not have yet.
                ("count", count.map_or(Json::Null, |n| Json::Number(n as f64))),
            ])
        });
        let environment = std::env::var("MARTEKO_ENV").unwrap_or_default();
        Json::object([("name", Json::from(self.name.as_str())), ("environment", Json::from(environment.as_str())), ("lists", Json::Array(lists.collect()))])
    }

    /// `{ "ask": "from pens", "sure": false }`
    fn asked(&self, body: &[u8]) -> Result<Json, String> {
        let body = std::str::from_utf8(body).ok().and_then(|b| json::parse(b).ok()).unwrap_or(Json::Null);
        let words = body.get("ask").as_str().ok_or("ask something first")?.trim();
        let Asked { mut query, mut values, show } = (self.words)(words, &[], &self.seen()).map_err(|e| e.replace(", and it is not in `with`", ""))?;
        let start = Instant::now();
        if !matches!(query.what, What::Items | What::Count | What::Any | What::Groups) {
            let what = match query.what {
                What::Add => "add",
                What::RemoveAll => "remove",
                _ => "change",
            };
            if body.get("sure").as_bool() != Some(true) {
                let count = if query.what == What::Add {
                    1
                } else {
                    // The new values come first, and these are only about which items.
                    let tests = Query { tests: query.tests.clone(), ..Query::new(What::Count, &query.list) };
                    whole(&self.ask(&tests, &values[query.set.len()..])?)
                };
                return Ok(Json::object([("change", Json::from(what)), ("list", Json::from(query.list.as_str())), ("count", Json::Number(count as f64))]));
            }
            let done = self.ask(&query, &values)?.changed;
            return Ok(Json::object([("done", Json::from(what)), ("list", Json::from(query.list.as_str())), ("count", Json::Number(done as f64))]));
        }
        let cut = query.what == What::Items && query.most == Most::All;
        if cut {
            // How many to leave out comes after this.
            query.most = Most::Given;
            values.insert(values.len() - usize::from(query.skip), Value::Whole(ROWS + 1));
        }
        let mut answer = self.ask(&query, &values)?;
        let more = answer.rows.len() > ROWS as usize;
        answer.rows.truncate(ROWS as usize);
        let list = self.list(&query.list)?;
        let (names, places): (Vec<String>, Vec<usize>) = match (&query.what, show) {
            (What::Count, _) => (vec!["count".into()], vec![0]),
            (What::Any, _) => (vec!["any".into()], vec![0]),
            (_, Show::Fields(fields)) => fields.into_iter().unzip(),
            (_, Show::One(at)) => (vec!["value".into()], vec![at]),
        };
        let kind = |name: &str| list.columns.iter().find(|c| c.name == name).map_or(ColumnKind::Whole, |c| c.kind);
        let hidden = |at: usize| query.what == What::Items && at > 0 && kind(&query.columns[at - 1]) == ColumnKind::Password;
        let cell = |row: &[Value], at: usize| match &row[at] {
            // Nobody has to see it, also when it is unreadable.
            _ if hidden(at) => Json::from("(a Password)"),
            Value::Null => Json::Null,
            Value::Whole(n) if query.what == What::Any => Json::Bool(*n != 0),
            // A browser does not keep every digit of a large number.
            Value::Whole(n) if n.unsigned_abs() > 1 << 53 => Json::from(n.to_string().as_str()),
            Value::Whole(n) => Json::Number(*n as f64),
            Value::Real(n) => Json::Number(*n),
            Value::Boolean(b) => Json::Bool(*b),
            Value::Text(text) => Json::from(&**text),
        };
        let rows = answer.rows.iter().map(|row| Json::Array(places.iter().map(|at| cell(row, *at)).collect()));
        Ok(Json::object([
            ("columns", Json::Array(names.iter().map(|n| Json::from(n.as_str())).collect())),
            ("rows", Json::Array(rows.collect())),
            ("more", Json::Bool(more)),
            ("ms", Json::Number((start.elapsed().as_secs_f64() * 1e4).round() / 10.0)),
        ]))
    }

    fn list(&self, name: &str) -> Result<&'static Table, String> {
        self.lists.iter().find(|l| l.name == name).ok_or_else(|| format!("there is no list `{name}`"))
    }

    fn ask(&self, query: &Query, values: &[Value]) -> Result<Answer, String> {
        match &mut *self.source.lock().unwrap_or_else(PoisonError::into_inner) {
            Source::Folder(folder) => folder.ask(query, values),
            Source::Database(db) => match db.own_store() {
                Some(store) => crate::own::door::answer(store, query, values),
                None => self.ask_other(db, query, values),
            },
        }
    }

    /// Another kind of database, or a server.
    fn ask_other(&self, db: &Database, query: &Query, values: &[Value]) -> Result<Answer, String> {
        let list = self.list(&query.list)?;
        let question = |query: &Query| -> Result<&'static Question, String> {
            let mut known = self.questions.lock().unwrap_or_else(PoisonError::into_inner);
            let name = format!("{query:?}");
            if let Some(q) = known.get(&name) {
                return Ok(q);
            }
            let q = question(query, list, db.dialect() == Dialect::Marteko)?;
            known.insert(name, q);
            Ok(q)
        };
        let q = question(query)?;
        let (reads, mut answer) = (matches!(query.what, What::Items | What::Count | What::Any | What::Groups), Answer::default());
        let count = (!reads && query.what != What::Add).then(|| question(&Query { tests: query.tests.clone(), ..Query::new(What::Count, &query.list) })).transpose()?;
        // Which value of a row is where in the answer: it can ask for a few fields only.
        let places: Vec<(usize, ColumnKind)> = match query.what {
            What::Items => {
                let place = |name: &String| list.columns.iter().position(|c| c.name == name).map(|at| (at + 1, list.columns[at].kind));
                [Some((0, ColumnKind::Whole))].into_iter().chain(query.columns.iter().map(place)).collect::<Option<_>>().ok_or("there is no such field")?
            }
            What::Groups => {
                let kind = |name: &String| if name == "id" { ColumnKind::Whole } else { list.columns.iter().find(|c| c.name == name).map_or(ColumnKind::Whole, |c| c.kind) };
                [kind(&query.by), ColumnKind::Whole].into_iter().chain(query.sums.iter().map(kind)).enumerate().collect()
            }
            _ => vec![(0, ColumnKind::Whole)],
        };
        let mut once = |link: &mut Link, tries: u32| -> crate::link::Done<()> {
            let Answer { rows, changed } = &mut answer;
            if reads {
                return link.ask(q, values, |row| rows.push(places.iter().map(|(at, kind)| crate::moves::cell(row, *at, *kind)).collect()));
            }
            link.begin(tries > 1)?;
            *changed = 1;
            match count {
                Some(count) => {
                    link.ask(count, &values[query.set.len()..], |row| *changed = row.whole(0) as u64)?;
                    link.change(q, values)?;
                }
                None => drop(link.add(q, values)?),
            }
            link.commit()
        };
        for tries in 0.. {
            let mut link = db.take(!reads).map_err(|e| e.text)?;
            let done = once(&mut link, tries);
            if done.is_err() && !reads {
                let _ = link.rollback();
            }
            db.give_back(link, !reads);
            match done {
                Ok(()) => break,
                Err(e) if e.again && !reads && tries < MAX_TRIES => {}
                Err(e) => return Err(e.text),
            }
        }
        Ok(answer)
    }
}

fn whole(answer: &Answer) -> i64 {
    if let Some([Value::Whole(n)]) = answer.rows.first().map(|r| &r[..]) { *n } else { 0 }
}

// ----------------------------------------------------------------------
// A question as a program has it
// ----------------------------------------------------------------------

fn keep<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

fn word(name: &str) -> &'static str {
    String::leak(name.into())
}

fn words(names: &[String]) -> &'static [&'static str] {
    Vec::leak(names.iter().map(|n| word(n)).collect())
}

/// It stays until the program stops: that is not long, and someone types each of them.
fn question(query: &Query, list: &'static Table, own: bool) -> Result<&'static Question, String> {
    let tests: Vec<Test> = query.tests.iter().map(|t| test(t, list, own, false)).collect::<Result<_, _>>()?;
    Ok(keep(Question {
        tests: Vec::leak(tests),
        sort: query.sort.as_ref().map(|(name, down)| (word(name), *down)),
        most: query.most,
        skip: query.skip,
        by: word(&query.by),
        sums: words(&query.sums),
        set: words(&query.set),
        ..Question::new(query.what, list)
    }))
}

/// `own`: it is a MartekoDB on a server. `turned`: it is inside a `not`.
fn test(want: &Want, list: &'static Table, own: bool, turned: bool) -> Result<Test, String> {
    Ok(match want {
        Want::And(a, b) => Test::And(keep(test(a, list, own, turned)?), keep(test(b, list, own, turned)?)),
        Want::Or(a, b) => Test::Or(keep(test(a, list, own, turned)?), keep(test(b, list, own, turned)?)),
        Want::Not(a) => Test::Not(keep(test(a, list, own, true)?)),
        Want::Compare(how, a, b) => {
            let column = |term: &Term| if let Term::Field(name) = term { list.columns.iter().find(|c| c.name == name) } else { None };
            let columns = [column(a), column(b)];
            // Databases do not agree on what that means for an item without a value.
            if let Some(c) = columns.iter().flatten().find(|c| !own && c.optional && (turned || *how == Compare::IsNot)) {
                return Err(format!("this kind of database cannot do `not` or `is not` with `{}` here, because that is optional", c.name));
            }
            if let (Compare::Is, Term::Field(name), Term::Boolean(true)) = (how, a, b) {
                return Ok(Test::Is(word(name)));
            }
            let other = if matches!(a, Term::Boolean(_)) { ColumnKind::Boolean } else { ColumnKind::Whole };
            let kind = columns.iter().flatten().next().map_or(other, |c| c.kind);
            Test::Compare(*how, side(a), side(b), kind)
        }
        Want::LoggedIn => return Err("this is something for a program".into()),
    })
}

fn side(term: &Term) -> Side {
    match term {
        Term::Field(name) => Side::Field(word(name)),
        Term::Given => Side::Given,
        Term::Whole(n) => Side::Whole(*n),
        Term::Boolean(b) => Side::Boolean(*b),
        Term::Empty => Side::Empty,
    }
}
