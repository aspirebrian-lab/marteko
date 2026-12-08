//! MartekoDB as a server. See `marteko-server/src/own/host.rs` for what it does.

mod words;

use std::path::PathBuf;

use marteko_server::martekodb::{Home, Host, allow_body, listen};

const HELP: &str = "martekodb          starts the database
martekodb new key  makes a new key for Owner, when nobody has the old one any more

The environment says the rest:
  PORT, HOST       where it listens: 8080, and only this computer
  MARTEKO_DATA     the folder for the data: MartekoDB.data, in the folder where you start it
  MARTEKO_MEMORY   how many megabytes of memory it can use
  MARTEKO_AZURE    the address of a container in Azure Blob Storage, instead of a folder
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

fn run(new_key: bool) -> Result<(), String> {
    let home = match outside("MARTEKO_AZURE") {
        Some(address) => Home::Azure(address),
        None => {
            let folder = outside("MARTEKO_DATA").map(PathBuf::from).unwrap_or_default();
            Home::Folder(folder.join("MartekoDB.data"), None)
        }
    };
    let entra = match (outside("MARTEKO_TENANT"), outside("MARTEKO_APP")) {
        (Some(tenant), Some(app)) => Some((tenant, app)),
        (None, None) => None,
        _ => return Err("for apps in Azure, it needs both MARTEKO_TENANT and MARTEKO_APP".into()),
    };
    let owner = outside("MARTEKO_OWNER");
    if owner.is_some() && entra.is_none() {
        return Err("MARTEKO_OWNER is someone in Azure, so it also needs MARTEKO_TENANT and MARTEKO_APP".into());
    }
    let host = Host::open(home, words::read, entra)?;
    if let Some(key) = host.owner(owner.as_deref(), new_key)? {
        println!("The key of Owner, who can do everything. You see it only now, so keep it somewhere safe:");
        println!("{key}");
    }
    if new_key {
        return Ok(());
    }
    allow_body(MOST);
    listen("MartekoDB", false, move |request| host.respond(request))
}
