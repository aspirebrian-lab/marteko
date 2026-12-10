//! MartekoDB as a server. See `marteko-server/src/own/host.rs` for what it does.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use martekodb::words;
use marteko_server::martekodb::{Backups, Home, Host, Keeper, When, allow_body, listen};

const HELP: &str = "martekodb          starts the database
martekodb new key  makes a new key for Owner, when nobody has the old one any more
martekodb backup to <file>  makes a copy of everything, also while the database runs
martekodb restore <file>    puts that copy back, when the database does not run

The environment says the rest:
  PORT, HOST       where it listens: 8080, and only this computer
  MARTEKO_DATA     the folder for the data: MartekoDB.data, in the folder where you start it
  MARTEKO_MEMORY   how many megabytes of memory it can use
  MARTEKO_AZURE    the address of a container in Azure Blob Storage, instead of a folder
  MARTEKO_BACKUP   where a copy of everything goes every day: a folder, or the address of a
                   container in Azure Blob Storage
  MARTEKO_BACKUP_AT  at what time: 03:00
  MARTEKO_KEEP     how many days it keeps those copies: for ever
  MARTEKO_TENANT   for apps in Azure: the id of your tenant in Microsoft Entra
  MARTEKO_APP      for apps in Azure: the id of the app registration of this database
  MARTEKO_OWNER    the object id in Azure of who can do everything
  MARTEKO_LOG_FORMAT=json  for a cloud that reads the log";

/// The most that can come in at once.
const MOST: usize = 64 << 20;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => run(false),
        ["new", "key"] => run(true),
        ["backup", "to", file] => home().and_then(|home| home.backup(Path::new(file))).map(|said| println!("{said}")),
        ["restore", file] => home().and_then(|home| home.restore(file)).map(|said| println!("{said}")),
        _ => {
            println!("{HELP}");
            Ok(())
        }
    };
    if let Err(e) = done {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn outside(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn home() -> Result<Home, String> {
    Ok(match outside("MARTEKO_AZURE") {
        Some(address) => Home::Azure(address, None),
        None => {
            let folder = outside("MARTEKO_DATA").map(PathBuf::from).unwrap_or_default();
            Home::Folder(folder.join("MartekoDB.data"), None)
        }
    })
}

/// The copies that it makes every day.
fn backups() -> Result<Option<Backups>, String> {
    let Some(to) = outside("MARTEKO_BACKUP") else {
        let extra = ["MARTEKO_BACKUP_AT", "MARTEKO_KEEP"].into_iter().find(|name| outside(name).is_some());
        return extra.map_or(Ok(None), |name| Err(format!("{name} is about the backups, and MARTEKO_BACKUP must say where they go")));
    };
    let at = outside("MARTEKO_BACKUP_AT").unwrap_or_else(|| "03:00".into());
    let second = read_time(&at).ok_or("MARTEKO_BACKUP_AT must be a time, like 03:00")?;
    let keep = outside("MARTEKO_KEEP").map(|days| days.parse().ok().filter(|d| *d > 0).ok_or("MARTEKO_KEEP must be a number of days, like 7"));
    Ok(Some(Backups { when: When::At(second), to: Keeper::read(&to)?, keep: keep.transpose()? }))
}

/// The second of the day.
fn read_time(time: &str) -> Option<u32> {
    let (hour, minute) = time.split_once(':').filter(|(_, m)| m.len() == 2)?;
    let (hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then_some(hour * 3600 + minute * 60)
}

#[test]
fn times() {
    assert_eq!([read_time("03:05"), read_time("3:05"), read_time("23:59")], [Some(11100), Some(11100), Some(86340)]);
    assert!(["", "3", "24:00", "03:60", "03:5", "x:00"].iter().all(|t| read_time(t).is_none()));
}

fn run(new_key: bool) -> Result<(), String> {
    let home = home()?;
    let entra = match (outside("MARTEKO_TENANT"), outside("MARTEKO_APP")) {
        (Some(tenant), Some(app)) => Some((tenant, app)),
        (None, None) => None,
        _ => return Err("for apps in Azure, it needs both MARTEKO_TENANT and MARTEKO_APP".into()),
    };
    let owner = outside("MARTEKO_OWNER");
    if owner.is_some() && entra.is_none() {
        return Err("MARTEKO_OWNER is someone in Azure, so it also needs MARTEKO_TENANT and MARTEKO_APP".into());
    }
    let backups = backups()?;
    let host = Arc::new(Host::open(home, words::read, entra)?);
    if let Some(key) = host.owner(owner.as_deref(), new_key)? {
        println!("The key of Owner, who can do everything. You see it only now, so keep it somewhere safe:");
        println!("{key}");
    }
    if new_key {
        return Ok(());
    }
    if let Some(backups) = backups {
        host.keep_backups(backups)?;
    }
    allow_body(MOST);
    listen("MartekoDB", false, move |request| host.respond(request))
}
