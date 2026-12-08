//! `marteko data` asks something while the app runs, and only the app can use its folder.
//!
//! So it leaves a question there, with a long key in it. Then the app opens a door: a port that
//! only this computer can reach, for whoever has that key. Whoever can write in the folder can
//! do everything with the data already.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use crate::database::{ALONE_AFTER, MAX_TRIES};
use crate::link::Done;
use crate::question::{Value, What};

use super::plan::Plan;
use super::query::Query;
use super::record::{Reader, number, text};
use super::{Connection, Store, wire};

/// The name of the files that the two leave for each other.
pub(super) const NAME: &str = "door";
/// How long nobody has to ask anything.
const WAITS: Duration = Duration::from_secs(10 * 60);
const MOST: usize = 256 << 20;

/// How an answer starts.
const WRONG: u8 = 0;
const DONE: u8 = 1;
/// Nobody did anything.
const GONE: u8 = 2;

/// What came back.
#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    pub rows: Vec<Vec<Value<'static>>>,
    /// How many items are new, different or gone.
    pub changed: u64,
}

/// Does what someone asks.
pub fn answer(store: &Arc<Store>, query: &Query, values: &[Value]) -> Result<Answer, String> {
    let find = |state: &super::State| -> Done<Rc<Plan>> {
        let plan = Plan::new(state, query)?;
        plan.fits(values)?;
        Ok(Rc::new(plan))
    };
    let mut answer = Answer::default();
    if matches!(query.what, What::Items | What::Count | What::Any | What::Groups) {
        let done = Connection::new(store).ask_with(find, values, |row| {
            answer.rows.push((0..row.len()).map(|i| row.view(i).value()).collect());
        });
        return done.map(|_| answer).map_err(|e| e.text);
    }
    for tries in 0.. {
        let mut c = Connection::new(store);
        let done = c.begin(tries >= ALONE_AFTER).and_then(|()| {
            let plan = c.with_state(find)?;
            match query.what {
                What::Add => c.add_one(&plan, values, 0).map(drop)?,
                _ => c.change_one(&plan, values)?,
            }
            answer.changed = c.work.changes.len() as u64;
            c.commit()
        });
        match done {
            Ok(()) => break,
            Err(e) if e.again && tries < MAX_TRIES => {}
            Err(e) => return Err(e.text),
        }
    }
    Ok(answer)
}

// ----------------------------------------------------------------------
// The app
// ----------------------------------------------------------------------

/// Opens the door for who has this key. Gives the number of the port.
pub(super) fn open(key: String, store: &Arc<Store>) -> Result<String, String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let store = Arc::downgrade(store);
    let work = move || {
        // Whoever asked for it comes at once.
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until {
            match listener.accept() {
                Ok((stream, _)) => {
                    // Someone without the key must not keep the other one out.
                    let (key, store) = (key.clone(), store.clone());
                    let talk = move || drop(talk(stream, &key, &store));
                    let _ = std::thread::Builder::new().name("marteko door".into()).spawn(talk);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    };
    std::thread::Builder::new().name("marteko door".into()).spawn(work).map_err(|e| e.to_string())?;
    Ok(port.to_string())
}

fn talk(mut stream: TcpStream, key: &str, store: &Weak<Store>) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut given = [0; 64];
    stream.read_exact(&mut given)?;
    // As long for one that is almost right.
    if key.len() != 64 || key.bytes().zip(given).fold(0, |all, (a, b)| all | (a ^ b)) != 0 {
        return Ok(());
    }
    stream.set_read_timeout(Some(WAITS))?;
    loop {
        let question = read_piece(&mut stream)?;
        // A server can close its database, and open it again. Then there is a new door.
        let Some(store) = store.upgrade() else { return write_piece(&mut stream, &[GONE]) };
        let mut r = Reader(&question);
        let asked = r.piece().and_then(Query::read).zip(r.values());
        let done = asked.ok_or("this is not a question".to_string()).and_then(|(query, values)| answer(&store, &query, &values));
        drop(store);
        let mut out = Vec::new();
        match done {
            Ok(answer) => {
                out.push(DONE);
                number(&mut out, answer.changed);
                number(&mut out, answer.rows.len() as u64);
                answer.rows.iter().for_each(|row| wire::values(&mut out, row.iter().map(super::View::from)));
            }
            Err(e) => {
                out.push(WRONG);
                text(&mut out, &e);
            }
        }
        write_piece(&mut stream, &out)?;
    }
}

fn read_piece(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut long = [0; 4];
    stream.read_exact(&mut long)?;
    let long = u32::from_le_bytes(long) as usize;
    if long > MOST {
        return Err(std::io::Error::other("this is too long"));
    }
    let mut piece = Vec::new();
    stream.take(long as u64).read_to_end(&mut piece)?;
    if piece.len() == long { Ok(piece) } else { Err(std::io::ErrorKind::UnexpectedEof.into()) }
}

fn write_piece(stream: &mut TcpStream, piece: &[u8]) -> std::io::Result<()> {
    stream.write_all(&[&(piece.len() as u32).to_le_bytes(), piece].concat())
}

// ----------------------------------------------------------------------
// Who asks
// ----------------------------------------------------------------------

/// A MartekoDB in a folder, that an app can use at the same time.
#[cfg(feature = "screen")]
pub struct Folder {
    folder: std::path::PathBuf,
    door: Option<TcpStream>,
}

#[cfg(feature = "screen")]
impl Folder {
    pub fn new(folder: &std::path::Path) -> Result<Folder, String> {
        if !folder.join("lock").exists() {
            return Err(format!("there is no database in {} yet", folder.display()));
        }
        Ok(Folder { folder: folder.into(), door: None })
    }

    pub fn ask(&mut self, query: &Query, values: &[Value]) -> Result<Answer, String> {
        let mut question = Vec::new();
        let mut words = Vec::new();
        query.write(&mut words);
        number(&mut question, words.len() as u64);
        question.extend(words);
        wire::values(&mut question, values.iter().map(super::View::from));
        // The app can stop and start between two questions.
        if let Some(mut door) = self.door.take() {
            // Nothing was asked yet when this does not work.
            if door_is_open(&door) && write_piece(&mut door, &question).is_ok() {
                let said = self.hear(door)?;
                if said != [GONE] {
                    return read_answer(&said);
                }
                self.door = None;
            }
        }
        if super::file::is_free(&self.folder)? {
            // Only for a moment, so the app can start.
            let mut opened = Store::open_looks(&self.folder, &[], false, super::file::Limits::of_this_computer(None))?;
            opened.unit.commit().map_err(|e| e.text)?;
            let done = answer(&opened.store, query, values)?;
            opened.store.file().map_or(Ok(()), super::file::Log::to_disk)?;
            return Ok(done);
        }
        let key: String = crate::login::random::<32>().iter().map(|b| format!("{b:02x}")).collect();
        let port = super::backup::ask(&self.folder, NAME, &key)?;
        let port: u16 = port.parse().map_err(|_| port)?;
        let lost = |e: std::io::Error| format!("the app does not answer: {e}");
        let mut door = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).map_err(lost)?;
        door.set_nodelay(true).map_err(lost)?;
        door.write_all(key.as_bytes()).map_err(lost)?;
        write_piece(&mut door, &question).map_err(lost)?;
        read_answer(&self.hear(door)?)
    }

    fn hear(&mut self, mut door: TcpStream) -> Result<Vec<u8>, String> {
        let said = read_piece(&mut door).map_err(|e| format!("the app stopped before it answered: {e}"))?;
        self.door = Some(door);
        Ok(said)
    }
}

#[cfg(feature = "screen")]
fn read_answer(said: &[u8]) -> Result<Answer, String> {
    let strange = || "the app says something strange. Is it made with another version of Marteko?".to_string();
    let mut r = Reader(said);
    if r.byte() != Some(DONE) {
        return Err(r.text().map_or_else(strange, String::from));
    }
    let (changed, count) = r.number().zip(r.count()).ok_or_else(strange)?;
    let row = |_| Some(r.values()?.into_iter().map(Value::kept).collect());
    Ok(Answer { changed, rows: (0..count).map(row).collect::<Option<_>>().ok_or_else(strange)? })
}

/// Is the other side still there? It never says something first.
#[cfg(feature = "screen")]
fn door_is_open(door: &TcpStream) -> bool {
    let quiet = door.set_nonblocking(true).is_ok() && matches!(door.peek(&mut [0]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
    door.set_nonblocking(false).is_ok() && quiet
}
