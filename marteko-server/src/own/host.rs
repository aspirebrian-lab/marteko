//! MartekoDB as a server: one database, for many apps and for people.
//!
//! Every request says who it is, with a key or with a token from Microsoft Entra. Who may do
//! what is in the database itself (`users.rs`), so a right that is gone counts at once.
//!
//! Lists that look different, or a new way to search, need a moment in which nobody uses the
//! database: the store closes and opens again with the new lists. Requests wait for that.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::Hasher;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::database::{ALONE_AFTER, MAX_TRIES};
use crate::http::{Request, Response};
use crate::link::{Done, Trouble};
use crate::log::{Level, log};
use crate::login::random;
use crate::question::{ColumnKind, Compare, Value, What};

use super::entra::Entra;
use super::plan::Plan;
use super::query::{Look, Query, Term, Want};
pub use super::query::{Asked, Seen, Show, Words};
use super::record::{self, Reader, number, text};
use super::state::{Field, Shape, State};
use super::users::{self, Rights, User};
use super::wire::{self, Step, Unit};
use super::backup::{Backups, Place, Restored, Snapshot, made, of_azure, of_folder, to_azure, to_file, to_folder};
use super::{Connection, KNOWN, Store, file, fit, lock};

/// Nobody but the server sees the lists that start with this.
pub(super) const HIDDEN: &str = "marteko:";
const USERS: &str = "marteko:users";
/// Another server can change who may do what, in the cloud.
const KNOWS: Duration = Duration::from_secs(1);
/// So many units are remembered, for an app that did not hear whether it worked.
const REMEMBERS: usize = 10_000;
const PLANS: usize = 2_000;
/// How long a copy waits for who makes it, and how many there can be.
const COPY_WAITS: Duration = Duration::from_secs(120);
const COPIES: usize = 4;
/// What the files of the server are called.
const NAME: &str = "MartekoDB";
/// The first user.
const OWNER: &str = "Owner";

/// Where the server keeps everything.
pub enum Home {
    /// A folder, and how much memory it can use, in megabytes.
    Folder(PathBuf, Option<usize>),
    /// The address of a container in Azure Blob Storage.
    Azure(String),
}

/// Why someone does not get an answer.
#[derive(Debug)]
pub(super) struct No(pub u16, pub String);

impl From<Trouble> for No {
    fn from(trouble: Trouble) -> No {
        No(if trouble.again { 409 } else { 400 }, trouble.text)
    }
}

pub(super) fn wrong(text: impl Into<String>) -> No {
    No(400, text.into())
}

/// It is not the fault of who asked.
fn broken(trouble: Trouble) -> No {
    No(if trouble.again { 409 } else { 500 }, trouble.text)
}

pub struct Host {
    home: Home,
    pub(super) words: Words,
    /// `None`: it opens again, in a moment.
    store: Mutex<Option<Arc<Store>>>,
    back: Condvar,
    /// Only one at a time changes what the lists look like.
    fitting: Mutex<()>,
    /// Another number after every start.
    server: u64,
    users: Mutex<Option<(Instant, Arc<Vec<User>>)>>,
    entra: Option<Entra>,
    /// The highest id that someone got in every list. Maybe it is not stored yet.
    ids: Mutex<HashMap<String, i64>>,
    units: Mutex<Units>,
    copies: Mutex<Vec<Copying>>,
}

/// Someone makes a copy over the network.
struct Copying {
    name: [u8; 16],
    user: String,
    snapshot: Snapshot,
    /// The number of the last piece, and that piece: the answer can be lost on the way.
    last: (u64, Vec<u8>),
    used: Instant,
}

type UnitName = (String, [u8; 16]);
/// By the question, with the number of the state that it is for.
type Plans = HashMap<Vec<u8>, (u64, Rc<Plan>)>;

thread_local! {
    static PLANNED: RefCell<Plans> = RefCell::default();
}

/// The units that were stored: `None` while that happens.
#[derive(Default)]
struct Units {
    answers: HashMap<UnitName, Option<Vec<u8>>>,
    order: VecDeque<UnitName>,
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs() as i64)
}

fn hidden() -> Vec<Look> {
    let field = |(name, optional): &(&str, bool)| Field { name: name.to_string(), kind: ColumnKind::Text, optional: *optional, gone: false };
    let look = |name: &str, fields: &[(&str, bool)]| Look {
        shape: Shape { name: name.into(), fields: fields.iter().map(field).collect() },
        searches: Vec::new(),
    };
    vec![
        look(USERS, &[("name", false), ("identity", true), ("key", true), ("rights", false)]),
        look(KNOWN, &[("list", false), ("fields", false)]),
    ]
}

/// A question about one of the hidden lists.
fn about(what: What, list: &str) -> Query {
    let look = hidden().into_iter().find(|l| l.shape.name == list).expect("it is one of them");
    Query { columns: look.shape.fields.into_iter().map(|f| f.name).collect(), ..Query::new(what, list) }
}

pub(super) fn planned(state: &State, query: &Query) -> Done<Rc<Plan>> {
    Ok(Rc::new(Plan::new(state, query)?))
}

struct MatchPlan {
    plan: Rc<Plan>,
    columns: u64,
    /// The earlier row and the position of its key in the projected columns.
    key: Option<(usize, usize)>,
    optional: bool,
}

fn match_table(r: &mut Reader<'_>) -> Option<Query> {
    let mut query = Query::new(What::Items, r.text()?);
    let count = r.count()?;
    if count > 2000 {
        return None;
    }
    query.columns = (0..count).map(|_| r.text().map(String::from)).collect::<Option<_>>()?;
    Some(query)
}

fn whole_key(state: &State, query: &Query, name: &str) -> bool {
    name == "id" || state.lists.iter().find(|list| list.shape.name == query.list)
        .is_some_and(|list| list.shape.fields.iter().any(|field| {
            field.name == name && field.kind == ColumnKind::Whole && !field.optional && !field.gone
        }))
}

fn match_plan(state: &State, user: &User, bytes: &[u8]) -> Result<Vec<MatchPlan>, No> {
    let mut r = Reader(bytes);
    let bad = || wrong("this is not a match query");
    let first = match_table(&mut r).ok_or_else(bad)?;
    let count = r.count().filter(|n| (1..64).contains(n)).ok_or_else(bad)?;
    allowed(user, What::Items, &first.list)?;
    let mut plans = vec![MatchPlan { plan: planned(state, &first)?, columns: 1 + first.columns.len() as u64, key: None, optional: false }];
    let mut tables = vec![first];
    for i in 0..count {
        let mut table = match_table(&mut r).ok_or_else(bad)?;
        let field = r.text().ok_or_else(bad)?;
        let earlier = r.count().filter(|n| *n <= i && !plans[*n].optional).ok_or_else(bad)?;
        let earlier_field = r.text().ok_or_else(bad)?;
        let optional = match r.byte() {
            Some(0) => false,
            Some(1) => true,
            _ => return Err(bad()),
        };
        allowed(user, What::Items, &table.list)?;
        let other = &tables[earlier];
        if !whole_key(state, &table, field) || !whole_key(state, other, earlier_field) {
            return Err(bad());
        }
        let column = if earlier_field == "id" { 0 } else {
            1 + other.columns.iter().position(|name| name == earlier_field).ok_or_else(bad)?
        };
        table.tests.push(Want::Compare(Compare::Is, Term::Field(field.into()), Term::Given));
        let plan = planned(state, &table)?;
        if !plan.indexed() {
            return Err(wrong("a match needs an index"));
        }
        plans.push(MatchPlan { plan, columns: 1 + table.columns.len() as u64, key: Some((earlier, column)), optional });
        tables.push(table);
    }
    if !r.0.is_empty() || plans.iter().map(|s| s.columns).sum::<u64>() > 2000 {
        return Err(bad());
    }
    Ok(plans)
}

type MatchOutput<'a> = dyn FnMut(&[Vec<u8>]) -> Result<(), No> + 'a;

fn match_rows(
    state: &State,
    steps: &[MatchPlan],
    rows: &mut Vec<Vec<u8>>,
    output: &mut MatchOutput<'_>,
) -> Result<(), No> {
    let Some(step) = steps.get(rows.len()) else { return output(rows) };
    let values = step.key.map(|(earlier, column)| {
        match Reader(&rows[earlier]).view(column) {
            Some(super::view::View::Whole(key)) => Ok(Value::Whole(key)),
            _ => Err(wrong("a match key must be a whole number")),
        }
    }).transpose()?;
    let mut found = false;
    let mut result = Ok(());
    step.plan.run(&state.lists[step.plan.list], None, values.as_slice(), true, &mut |row| {
        if result.is_err() { return; }
        found = true;
        let mut cells = Vec::new();
        for i in 0..row.len() {
            record::view(&mut cells, row.view(i));
        }
        rows.push(cells);
        result = match_rows(state, steps, rows, output);
        rows.pop();
    }).map_err(|e| broken(super::text(e).into()))?;
    result?;
    if !found && step.optional {
        rows.push(vec![0; step.columns as usize]);
        let result = match_rows(state, steps, rows, output);
        rows.pop();
        result?;
    }
    Ok(())
}

pub(super) fn reads(what: What) -> bool {
    matches!(what, What::Items | What::Count | What::Any | What::Groups)
}

impl Connection {
    fn add_to(&mut self, query: &Query, values: &[Value]) -> Done<i64> {
        let plan = self.with_state(|state| planned(state, query))?;
        self.add_one(&plan, values, 0)
    }

    fn change_in(&mut self, query: &Query, values: &[Value]) -> Done<()> {
        let plan = self.with_state(|state| planned(state, query))?;
        self.change_one(&plan, values)
    }
}

impl Home {
    /// `martekodb backup to shop.backup`
    pub fn backup(&self, file: &std::path::Path) -> Result<String, String> {
        match self {
            Home::Folder(folder, _) => of_folder(folder, file).map(|size| made(file, size)),
            Home::Azure(address) => {
                let mut snapshot = of_azure(address, NAME)?;
                to_file(file, &mut || snapshot.next())
            }
        }
    }

    /// `martekodb restore shop.backup`
    pub fn restore(&self, file: &str) -> Result<String, String> {
        let from = Place::read(file)?;
        let done: Restored = match self {
            Home::Folder(folder, _) => to_folder(&from, folder)?,
            Home::Azure(address) => to_azure(&from, address, NAME, std::path::Path::new(""))?,
        };
        Ok(done.to_string())
    }

    fn open(&self, looks: &[Look]) -> Done<super::Opened> {
        match self {
            Home::Folder(folder, memory) => {
                let opened = Store::open_looks(folder, looks, true, file::Limits::of_this_computer(*memory))?;
                file::start(&opened.store)?;
                Ok(opened)
            }
            Home::Azure(address) => Store::open_azure_with(address, NAME, looks, true, super::cloud::LIMITS),
        }
    }
}

impl Host {
    /// Opens the database, or makes it. Apps in Azure can log in when `entra` has the tenant
    /// and the app registration.
    pub fn open(home: Home, words: Words, entra: Option<(String, String)>) -> Result<Host, String> {
        let mut opened = home.open(&hidden()).map_err(|e| e.text)?;
        opened.unit.commit().map_err(|e| e.text)?;
        Ok(Host {
            home,
            words,
            store: Mutex::new(Some(opened.store)),
            back: Condvar::new(),
            fitting: Mutex::default(),
            server: u64::from_le_bytes(random()).max(1),
            users: Mutex::default(),
            entra: entra.map(|(tenant, app)| Entra::new(&tenant, &app, "https://login.microsoftonline.com")),
            ids: Mutex::default(),
            units: Mutex::default(),
            copies: Mutex::default(),
        })
    }

    /// Makes a copy of everything, every time.
    pub fn keep_backups(self: &Arc<Host>, backups: Backups) -> Result<(), String> {
        let host = Arc::downgrade(self);
        backups.start(NAME, move || host.upgrade().map(|host| Snapshot::of(&host.store())))
    }

    pub(super) fn store(&self) -> Arc<Store> {
        let mut store = lock(&self.store);
        loop {
            match &*store {
                Some(store) => return store.clone(),
                None => store = self.back.wait(store).unwrap_or_else(PoisonError::into_inner),
            }
        }
    }

    // ------------------------------------------------------------------
    // Users
    // ------------------------------------------------------------------

    /// Someone must be able to make the other users. Gives a new key, when there is one to
    /// show. `identity`: who it is in Azure. `lost`: nobody has the old key any more.
    pub fn owner(&self, identity: Option<&str>, lost: bool) -> Result<Option<String>, String> {
        if let Some(id) = identity.filter(|id| !users::is_id(id)) {
            return Err(format!("`{id}` is not an object id of Azure"));
        }
        let identity = identity.map(str::to_ascii_lowercase);
        let users = self.users().map_err(|no| no.1)?;
        let old = users.iter().find(|u| u.name == OWNER);
        let same = identity.is_none() || old.is_some_and(|o| o.identity == identity);
        if !users.is_empty() && same && !lost {
            return Ok(None);
        }
        let has_key = lost || identity.is_none() || old.is_some_and(|o| o.key.is_some());
        let user = User {
            name: OWNER.into(),
            identity: identity.or_else(|| old.and_then(|o| o.identity.clone())),
            key: has_key.then_some(None),
            rights: Rights::everything(),
        };
        let keys = self.put_users(vec![user], lost).map_err(|no| no.1)?;
        Ok(keys.into_iter().next().map(|(_, key)| key))
    }

    pub(super) fn users(&self) -> Result<Arc<Vec<User>>, No> {
        if let Some((read, users)) = &*lock(&self.users)
            && read.elapsed() < KNOWS
        {
            return Ok(users.clone());
        }
        self.forget_copies();
        let store = self.store();
        // Who reads keeps this, so nobody puts an older answer over a newer one.
        let mut known = lock(&self.users);
        let users = read_users(&mut Connection::new(&store))?;
        let users: Arc<Vec<User>> = Arc::new(users.into_iter().map(|(_, user)| user).collect());
        *known = Some((Instant::now(), users.clone()));
        Ok(users)
    }

    /// Does something with the users, and then everyone knows it.
    fn change_users<T>(&self, work: impl Fn(&mut Connection, Vec<(i64, User)>) -> Result<T, No>) -> Result<T, No> {
        let done = in_unit(&self.store(), |c| {
            let users = read_users(c)?;
            let done = work(c, users)?;
            // Nobody can close the door behind them.
            if !read_users(c)?.iter().any(|(_, u)| u.rights.users) {
                return Err(wrong("then nobody can change the users any more: give someone else `can change users` first"));
            }
            Ok(done)
        });
        *lock(&self.users) = None;
        done
    }

    /// Adds these users, or puts them in the place of the ones with the same name. Gives the
    /// new keys. Other rights are no reason for another key, unless `new_keys` says so.
    pub(super) fn put_users(&self, new: Vec<User>, new_keys: bool) -> Result<Vec<(String, String)>, No> {
        self.change_users(|c, old| {
            let mut keys = Vec::new();
            for user in &new {
                let before = old.iter().find(|(_, o)| o.name == user.name);
                let kept = before.and_then(|(_, o)| o.key.clone().flatten()).filter(|_| !new_keys);
                let hash = user.key.as_ref().map(|_| kept.unwrap_or_else(|| {
                    let key = users::new_key();
                    let hash = users::hash(&key);
                    keys.push((user.name.clone(), key));
                    hash
                }));
                let optional = |text: Option<String>| text.map_or(Value::Null, |t| Value::Text(t.into()));
                let values = [
                    before.map_or(Value::Null, |(id, _)| Value::Whole(*id)),
                    Value::Text(user.name.clone().into()),
                    optional(user.identity.clone()),
                    optional(hash),
                    Value::Text(user.rights.to_string().into()),
                ];
                if before.is_some() {
                    c.change_in(&about(What::Update, USERS), &values)?;
                } else {
                    c.add_to(&about(What::Add, USERS), &values)?;
                }
            }
            Ok(keys)
        })
    }

    pub(super) fn remove_user(&self, name: &str) -> Result<(), No> {
        self.change_users(|c, users| {
            let (id, _) = users.iter().find(|(_, u)| u.name == name).ok_or_else(|| wrong(format!("there is no user `{name}`")))?;
            Ok(c.change_in(&about(What::Remove, USERS), &[Value::Whole(*id)])?)
        })
    }

    fn who(&self, request: &Request) -> Result<User, No> {
        let no = |why: &str| No(401, why.into());
        let token = match request.authorization.split_once(' ') {
            Some((how, token)) if how.eq_ignore_ascii_case("bearer") => token.trim(),
            _ => return Err(no("say who you are: send your key as `Authorization: Bearer mko_...`")),
        };
        let users = self.users()?;
        if token.starts_with("mko_") {
            let hash = Some(Some(users::hash(token)));
            return users.iter().find(|u| u.key == hash).cloned().ok_or_else(|| no("nobody has this key"));
        }
        let Some(entra) = &self.entra else {
            return Err(no("this is not a key of this server. For a token of Azure, the server needs MARTEKO_TENANT and MARTEKO_APP"));
        };
        let id = entra.who(token).map_err(|e| No(503, e))?.ok_or_else(|| no("this token is not right, or it is too old"))?;
        let user = users.iter().find(|u| u.identity.as_ref() == Some(&id));
        user.cloned().ok_or_else(|| no(&format!("there is no user with the identity {id}")))
    }

    // ------------------------------------------------------------------
    // Requests
    // ------------------------------------------------------------------

    pub fn respond(&self, request: &Request) -> Response {
        // For whoever looks whether the server is there.
        if request.reads() && request.path == "/health" {
            return Response::json(200, "{\"ok\":true}".into());
        }
        let user = match self.who(request) {
            Ok(user) => user,
            Err(No(status, text)) => {
                if !request.authorization.is_empty() {
                    log(Level::Warning, format_args!("Someone at {} cannot log in: {text}", request.visitor()), &[]);
                }
                return Response::problem(status, &text);
            }
        };
        let json = |text: String| Response::json(200, text);
        let done = match (request.method.as_str(), request.path.as_str()) {
            ("POST", wire::UNIT) => self.unit(&user, &request.body).map(Response::bytes),
            ("POST", wire::IDS) => self.give_ids(&user, &request.body).map(Response::bytes),
            ("POST", wire::LISTS) => self.lists(&user, &request.body).map(Response::bytes),
            ("POST", wire::BACKUP) => self.backup(&user, &request.body).map(Response::bytes),
            ("POST", "/ask") => self.ask_in_words(&user, &request.body).map(json),
            ("GET" | "HEAD", "/lists") => Ok(json(self.show_lists(&user))),
            ("GET" | "HEAD", "/users") => self.show_users(&user).map(json),
            (_, path) if path.starts_with("/app/") => {
                Err(No(404, "this app and this server do not understand each other: make both with the same version of Marteko".into()))
            }
            (_, "/ask") => Err(No(405, "ask with POST, like { \"ask\": \"from pens\" }".into())),
            _ => Err(No(404, "there is nothing at this address: ask something at /ask".into())),
        };
        done.unwrap_or_else(|No(status, text)| {
            let level = match status {
                403 => Some(Level::Warning),
                500.. => Some(Level::Error),
                _ => None,
            };
            if let Some(level) = level {
                log(level, format_args!("{}: {text}", user.name), &[("user", &user.name)]);
            }
            Response::problem(status, &text)
        })
    }

    /// Finds the plan for a question of an app, and whether it may ask that.
    fn plan(&self, state: &State, user: &User, query: &[u8], values: &[Value]) -> Result<Rc<Plan>, No> {
        let known = PLANNED.with_borrow(|all| all.get(query).filter(|(number, _)| *number == state.number).map(|(_, plan)| plan.clone()));
        let plan = if let Some(plan) = known {
            allowed(user, plan.what, &plan.name)?;
            plan
        } else {
            let read = Query::read(query).ok_or_else(|| wrong("this is not a question"))?;
            allowed(user, read.what, &read.list)?;
            let plan = planned(state, &read)?;
            PLANNED.with_borrow_mut(|all| {
                if all.len() >= PLANS {
                    all.clear();
                }
                all.insert(query.to_vec(), (state.number, plan.clone()));
            });
            plan
        };
        plan.fits(values).map_err(wrong)?;
        Ok(plan)
    }

    /// What nobody finishes must not stay in memory.
    fn forget_copies(&self) {
        lock(&self.copies).retain(|c| c.used.elapsed() < COPY_WAITS);
    }

    /// The next piece of a copy: see `wire::BACKUP`.
    fn backup(&self, user: &User, body: &[u8]) -> Result<Vec<u8>, No> {
        if !user.rights.backups {
            return Err(No(403, format!("`{}` cannot do this: it needs the right `can make backups`", user.name)));
        }
        self.forget_copies();
        let (mut copy, wanted) = if body.is_empty() {
            if lock(&self.copies).iter().filter(|c| !c.last.1.is_empty()).count() >= COPIES {
                return Err(No(503, "others are making a backup now: try it again in a few minutes".into()));
            }
            log(Level::Info, format_args!("{} makes a backup", user.name), &[("user", &user.name)]);
            let snapshot = Snapshot::of(&self.store());
            (Copying { name: random(), user: user.name.clone(), snapshot, last: (0, Vec::new()), used: Instant::now() }, 1)
        } else {
            let asked = body.split_first_chunk::<16>().and_then(|(name, n)| Some((name, u64::from_le_bytes(n.try_into().ok()?))));
            let (name, number) = asked.ok_or_else(|| wrong("this is not a question about a backup"))?;
            // Nobody else can go on with it meanwhile. The first piece has the number 1 here.
            let mut copies = lock(&self.copies);
            let at = copies.iter().position(|c| c.name == *name && c.user == user.name);
            let at = at.ok_or_else(|| wrong("the server does not know this backup any more: start again"))?;
            (copies.swap_remove(at), number.saturating_add(1))
        };
        if wanted == copy.last.0 + 1 {
            let piece = copy.snapshot.next().map_err(|e| No(500, e))?;
            copy.last = (wanted, piece.unwrap_or_default());
        } else if wanted != copy.last.0 {
            return Err(wrong("this is not the next piece of the backup"));
        }
        let answer = [&copy.name[..], &copy.last.1].concat();
        copy.used = Instant::now();
        // After the last piece it stays for a moment, for who did not hear that.
        lock(&self.copies).push(copy);
        Ok(answer)
    }

    fn unit(&self, user: &User, body: &[u8]) -> Result<Vec<u8>, No> {
        let unit = Unit::read(body).ok_or_else(|| wrong("this is not a unit"))?;
        if !unit.ends {
            return self.run(user, &unit);
        }
        if unit.again && unit.server != self.server {
            return Err(No(500, "the database stopped, and nobody knows whether this was stored".into()));
        }
        let name = (user.name.clone(), unit.name);
        if let Some(answer) = self.remembered(&name)? {
            return Ok(answer);
        }
        /// Also when something breaks: then it can be tried again.
        struct Busy<'a>(&'a Host, &'a UnitName, Option<Vec<u8>>);
        impl Drop for Busy<'_> {
            fn drop(&mut self) {
                let mut units = lock(&self.0.units);
                if let Some(answer) = self.2.take() {
                    units.answers.insert(self.1.clone(), Some(answer));
                } else {
                    units.answers.remove(self.1);
                }
            }
        }
        let mut busy = Busy(self, &name, None);
        let answer = self.run(user, &unit)?;
        busy.2 = Some(answer.clone());
        drop(busy);
        log_changes(user, &unit);
        Ok(answer)
    }

    /// What this unit gave, when it happened already. If not, it starts now.
    fn remembered(&self, name: &UnitName) -> Result<Option<Vec<u8>>, No> {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let mut units = lock(&self.units);
            match units.answers.get(name) {
                Some(Some(answer)) => return Ok(Some(answer.clone())),
                // The first one is still busy.
                Some(None) if Instant::now() > until => return Err(No(503, "this takes too long".into())),
                Some(None) => {}
                None => {
                    units.answers.insert(name.clone(), None);
                    units.order.push_back(name.clone());
                    if units.order.len() > REMEMBERS
                        && let Some(old) = units.order.pop_front()
                    {
                        units.answers.remove(&old);
                    }
                    return Ok(None);
                }
            }
            drop(units);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn run(&self, user: &User, unit: &Unit) -> Result<Vec<u8>, No> {
        let store = self.store();
        let version = if unit.server == self.server { unit.version } else { 0 };
        let head = self.server.to_le_bytes();
        // Mostly it only reads one thing, and that keeps nobody waiting.
        if !unit.ends
            && let Some((Step::Ask(query, values, None), before)) = unit.steps.split_last()
            && before.iter().all(|s| matches!(s, Step::Ask(_, _, Some(_))))
        {
            let mut rows = Vec::new();
            let saw = self.ask(&mut Connection::new(&store), user, query, values, &mut rows)?;
            if before.is_empty() || (saw != 0 && saw == version) {
                let mut out = Vec::with_capacity(rows.len() + 18);
                out.extend(head);
                number(&mut out, saw);
                out.append(&mut rows);
                return Ok(out);
            }
        }
        let mut tries = 0;
        loop {
            let mut c = Connection::new(&store);
            let mut out = head.to_vec();
            let done = c.begin(tries >= ALONE_AFTER).map_err(broken).and_then(|()| {
                let saw = c.with_state(|state| state.version);
                number(&mut out, saw);
                self.steps(&mut c, user, unit, saw != 0 && saw == version, &mut out)?;
                if unit.ends { c.commit() } else { c.rollback() }.map_err(broken)
            });
            match done {
                Ok(()) => return Ok(out),
                // In the cloud another server can be first. Then this looks again at what the
                // unit read.
                Err(No(409, _)) if unit.ends && tries < MAX_TRIES && matches!(self.home, Home::Azure(_)) => tries += 1,
                Err(no) => return Err(no),
            }
        }
    }

    /// `same`: nothing changed since the unit read something.
    fn steps(&self, c: &mut Connection, user: &User, unit: &Unit, same: bool, out: &mut Vec<u8>) -> Result<(), No> {
        for step in &unit.steps {
            match step {
                Step::Ask(_, _, Some(_)) if same => {}
                Step::Ask(query, values, Some(saw)) => {
                    let mut rows = Vec::new();
                    self.ask(c, user, query, values, &mut rows)?;
                    if rows[..8] != saw.to_le_bytes() {
                        return Err(No(409, "someone else changed the same at the same time".into()));
                    }
                }
                Step::Ask(query, values, None) => _ = self.ask(c, user, query, values, out)?,
                Step::Add(query, values, reserved) => {
                    let plan = c.with_state(|state| self.plan(state, user, query, values))?;
                    if plan.what != What::Add {
                        return Err(wrong("this is not a new item"));
                    }
                    if values[0] == Value::Null {
                        record::whole(out, self.add(c, &plan, values)?);
                    } else {
                        let clash = |e: Trouble| if *reserved { No(409, e.text) } else { e.into() };
                        c.add_one(&plan, values, 0).map_err(clash)?;
                    }
                }
                Step::Change(query, values) => {
                    let plan = c.with_state(|state| self.plan(state, user, query, values))?;
                    match (plan.what, &values[..]) {
                        // Whoever can log someone in, can do what that person can.
                        (What::LogIn, [_, Value::Text(list), ..]) => allowed(user, What::Update, list)?,
                        // Nobody can end what is still good.
                        (What::CleanLogins, [Value::Whole(until)]) => {
                            c.change_one(&plan, &[Value::Whole((*until).min(now()))])?;
                            continue;
                        }
                        (what, _) if reads(what) || what == What::Add => return Err(wrong("this is not a change")),
                        _ => {}
                    }
                    c.change_one(&plan, values)?;
                }
            }
        }
        Ok(())
    }

    /// Adds a hash of what it finds, how many rows there are, and all of them.
    fn ask(&self, c: &mut Connection, user: &User, query: &[u8], values: &[Value], out: &mut Vec<u8>) -> Result<u64, No> {
        if let Some(match_query) = query.strip_prefix(&[wire::MATCH]) {
            if !values.is_empty() {
                return Err(wrong("a match takes no values"));
            }
            return self.ask_match(c, user, match_query, out);
        }
        let start = out.len();
        out.extend([0; 12]);
        let mut count = 0u32;
        let mut no = None;
        let find = |state: &State| {
            let plan = self.plan(state, user, query, values).and_then(|plan| if reads(plan.what) { Ok(plan) } else { Err(wrong("this is not a question")) });
            plan.map_err(|e| {
                no = Some(e);
                Trouble::from(String::new())
            })
        };
        let saw = c.ask_with(find, values, |row| {
            count += 1;
            row.write(out);
        });
        if let Some(no) = no {
            return Err(no);
        }
        let saw = saw.map_err(broken)?;
        out[start + 8..start + 12].copy_from_slice(&count.to_le_bytes());
        let mut hash = DefaultHasher::new();
        hash.write(&out[start + 8..]);
        out[start..start + 8].copy_from_slice(&hash.finish().to_le_bytes());
        Ok(saw)
    }

    fn ask_match(&self, c: &mut Connection, user: &User, query: &[u8], out: &mut Vec<u8>) -> Result<u64, No> {
        c.make(false);
        let state = c.with_state(Clone::clone);
        let steps = match_plan(&state, user, query)?;
        let start = out.len();
        out.extend([0; 12]);
        let columns = steps.iter().map(|s| s.columns).sum();
        let mut count = 0u32;
        match_rows(&state, &steps, &mut Vec::with_capacity(steps.len()), &mut |rows| {
            let size = out.len() - start + rows.iter().map(Vec::len).sum::<usize>();
            if size > (64 << 20) - 10 {
                return Err(wrong("the matched rows exceed 64 MB"));
            }
            number(out, columns);
            for row in rows {
                out.extend_from_slice(row);
            }
            count += 1;
            Ok(())
        })?;
        out[start + 8..start + 12].copy_from_slice(&count.to_le_bytes());
        let mut hash = DefaultHasher::new();
        hash.write(&out[start + 8..]);
        out[start..start + 8].copy_from_slice(&hash.finish().to_le_bytes());
        Ok(state.version)
    }

    /// Adds an item that has no id yet.
    pub(super) fn add(&self, c: &mut Connection, plan: &Plan, values: &[Value]) -> Done<i64> {
        let mut ids = lock(&self.ids);
        let above = ids.get(&*plan.name).copied().unwrap_or(0);
        let id = c.add_one(plan, values, above)?;
        ids.insert((*plan.name).into(), id);
        Ok(id)
    }

    /// Ids for items that are not stored yet: the list, and how many. Gives the first one.
    fn give_ids(&self, user: &User, body: &[u8]) -> Result<Vec<u8>, No> {
        let mut r = Reader(body);
        let (list, count) = r.text().zip(r.number()).ok_or_else(|| wrong("this is not a question"))?;
        allowed(user, What::Add, list)?;
        let store = self.store();
        let mut ids = lock(&self.ids);
        let last = Connection::new(&store).with_state(|state| state.lists.iter().find(|l| l.shape.name == list).map(|l| l.last));
        let last = last.ok_or_else(|| wrong(format!("there is no list `{list}`")))?.max(ids.get(list).copied().unwrap_or(0));
        let next = last.checked_add(count.clamp(1, 1000) as i64).ok_or_else(|| wrong(format!("`{list}` has no ids left")))?;
        ids.insert(list.into(), next);
        let mut out = Vec::new();
        record::whole(&mut out, last + 1);
        Ok(out)
    }

    // ------------------------------------------------------------------
    // Lists
    // ------------------------------------------------------------------

    /// An app starts, and says which lists it has. Gives 0 when they are there, or 1 and which
    /// ones are new: then the app comes back with their first items.
    fn lists(&self, user: &User, body: &[u8]) -> Result<Vec<u8>, No> {
        let strange = || wrong("these are not lists");
        let mut r = Reader(body);
        let looks = wire::read_looks(&mut r).filter(|looks| are_right(looks)).ok_or_else(strange)?;
        let items = match r.byte().ok_or_else(strange)? {
            0 => None,
            _ => Some(Unit::read(r.0).ok_or_else(strange)?),
        };
        let _one = lock(&self.fitting);
        let (different, new, more) = Connection::new(&self.store()).with_state(|state| {
            let (shapes, new) = fit(state, &looks, true).map_err(wrong)?;
            let has = |look: &Look, names: &Vec<String>| state.lists.iter().any(|l| l.shape.name == look.shape.name && l.searches.iter().any(|s| s.names == *names));
            let missing = |look: &'_ Look| -> Vec<(String, Vec<String>)> {
                look.searches.iter().filter(|names| !has(look, names)).map(|names| (look.shape.name.clone(), names.clone())).collect()
            };
            let more: Vec<_> = looks.iter().flat_map(missing).collect();
            Ok::<_, No>((shapes != state.shapes(), new, more))
        })?;
        let mut answer = self.server.to_le_bytes().to_vec();
        let can = user.rights.lists;
        if !different && (more.is_empty() || !can) {
            answer.push(0);
            return Ok(answer);
        }
        let new: Vec<String> = new.into_iter().map(|at| looks[at].shape.name.clone()).collect();
        if !can {
            let what = new.first().map_or_else(|| "its lists are different here".into(), |name| format!("there is no list `{name}` yet"));
            return Err(No(403, format!("{what}, and `{}` cannot change that: it needs the right `can change lists`", user.name)));
        }
        if items.is_none() && !new.is_empty() {
            answer.push(1);
            number(&mut answer, new.len() as u64);
            new.iter().for_each(|name| text(&mut answer, name));
            return Ok(answer);
        }
        self.open_again(&looks, &more, |c| {
            for step in items.iter().flat_map(|unit| &unit.steps) {
                let Step::Add(query, values, _) = step else { return Err(strange()) };
                let query = Query::read(query).filter(|q| q.what == What::Add).ok_or_else(strange)?;
                // Another copy of the app can be first: then it has its first items.
                if new.contains(&query.list) {
                    let plan = c.with_state(|state| planned(state, &query))?;
                    let added = plan.fits(values).map_err(Trouble::from).and_then(|()| c.add_one(&plan, values, 0));
                    added.map_err(|e| wrong(format!("the first items do not fit in `{}`: {}", query.list, e.text)))?;
                }
            }
            Ok(())
        })?;
        let names: Vec<&str> = looks.iter().map(|l| &*l.shape.name).collect();
        log(Level::Info, format_args!("{} changed how lists look: {}", user.name, names.join(", ")), &[("user", &user.name)]);
        answer.push(0);
        Ok(answer)
    }

    /// Closes the store, and opens it with these lists.
    fn open_again(&self, looks: &[Look], more: &[(String, Vec<String>)], fill: impl Fn(&mut Connection) -> Result<(), No>) -> Result<(), No> {
        if let Some(store) = lock(&self.store).take() {
            let left = Arc::downgrade(&store);
            drop(store);
            // Everyone who is busy finishes first.
            while left.strong_count() > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let all: Vec<Look> = hidden().into_iter().chain(looks.iter().cloned()).collect();
        let opened = self.home.open(&all).map_err(broken).and_then(|mut opened| {
            let c = &mut opened.unit;
            for (list, fields) in more {
                c.add_to(&about(What::Add, KNOWN), &[Value::Null, Value::Text(list.into()), Value::Text(fields.join(",").into())])?;
            }
            fill(c)?;
            c.commit().map_err(broken)?;
            Ok(opened.store)
        });
        let (store, done) = match opened {
            Ok(store) => (store, Ok(())),
            Err(no) => {
                // As it was.
                let same = self.home.open(&hidden()).and_then(|mut opened| opened.unit.commit().map(|()| opened.store));
                (same.unwrap_or_else(|e| stop(&e.text)), Err(no))
            }
        };
        *lock(&self.store) = Some(store);
        self.back.notify_all();
        done
    }
}

/// Without its database, there is nothing that this program can do.
fn stop(why: &str) -> ! {
    eprintln!("error: cannot open the database again: {why}");
    std::process::exit(1);
}

/// All of it happens, or nothing.
pub(super) fn in_unit<T>(store: &Arc<Store>, work: impl Fn(&mut Connection) -> Result<T, No>) -> Result<T, No> {
    let mut tries = 0;
    loop {
        let mut c = Connection::new(store);
        let done = c.begin(tries >= ALONE_AFTER).map_err(broken).and_then(|()| {
            let done = work(&mut c)?;
            c.commit().map_err(broken).map(|()| done)
        });
        match done {
            Err(No(409, _)) if tries < MAX_TRIES => tries += 1,
            done => return done,
        }
    }
}

fn read_users(c: &mut Connection) -> Result<Vec<(i64, User)>, No> {
    let mut users = Vec::new();
    let all = about(What::Items, USERS);
    c.ask_with(|state| planned(state, &all), &[], |row| {
        let optional = |i: usize| (!row.is_null(i)).then(|| row.text(i).into_owned());
        let user = User {
            name: row.text(1).into(),
            identity: optional(2),
            key: optional(3).map(Some),
            // We wrote it, so it is right. If not, nothing is allowed.
            rights: row.text(4).parse().unwrap_or_default(),
        };
        users.push((row.whole(0), user));
    }).map_err(broken)?;
    Ok(users)
}

pub(super) fn allowed(user: &User, what: What, list: &str) -> Result<(), No> {
    let rights = &user.rights;
    let (lists, word) = match what {
        What::Items | What::Count | What::Any | What::Groups => (&rights.read, "read"),
        What::Add => (&rights.add, "add"),
        What::Update | What::UpdateAll => (&rights.change, "change"),
        What::Remove | What::RemoveAll => (&rights.remove, "remove"),
        // These are not about a list. `Host::steps` looks at the rest.
        What::LogIn | What::LogOut | What::CleanLogins => return Ok(()),
    };
    if list.starts_with(HIDDEN) {
        return Err(wrong(format!("there is no list `{list}`")));
    }
    if lists.has(list) { Ok(()) } else { Err(No(403, format!("`{}` cannot do this: it needs the right `can {word} {list}`", user.name))) }
}

fn are_right(looks: &[Look]) -> bool {
    let good = |name: &str| !name.is_empty() && name.len() <= 200 && !name.contains([':', ',', '"']) && !name.chars().any(char::is_control);
    looks.iter().enumerate().all(|(i, Look { shape, searches })| {
        let once = looks[..i].iter().all(|l| l.shape.name != shape.name);
        let field = |(i, f): (usize, &Field)| good(&f.name) && f.name != "id" && !f.gone && shape.position(&f.name) == Some(i);
        let known = |names: &Vec<String>| !names.is_empty() && names.iter().all(|n| shape.position(n).is_some());
        once && good(&shape.name) && shape.fields.iter().enumerate().all(field) && searches.iter().all(known)
    })
}

/// Who changed what. Not what is in it.
fn log_changes(user: &User, unit: &Unit) {
    let mut all: Vec<(String, usize)> = Vec::new();
    for step in &unit.steps {
        let (Step::Add(query, ..) | Step::Change(query, _)) = step else { continue };
        let Some(query) = Query::read(query) else { continue };
        let what = match query.what {
            What::Add => format!("add {}", query.list),
            What::Update | What::UpdateAll => format!("change {}", query.list),
            What::Remove | What::RemoveAll => format!("remove {}", query.list),
            What::LogIn => "log in".into(),
            What::LogOut => "log out".into(),
            _ => continue,
        };
        match all.iter_mut().find(|(w, _)| *w == what) {
            Some((_, count)) => *count += 1,
            None => all.push((what, 1)),
        }
    }
    if !all.is_empty() {
        let all: Vec<String> = all.into_iter().map(|(what, count)| if count == 1 { what } else { format!("{what} ({count} times)") }).collect();
        log(Level::Info, format_args!("{}: {}", user.name, all.join(", ")), &[("user", &user.name)]);
    }
}
