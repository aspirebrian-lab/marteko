//! `marteko backup to shop.backup`: the program does that itself, because it knows where its
//! database is and how to log in there. So this also works where there is only the program:
//! `shop backup to shop.backup`.

use std::path::Path;

use crate::place::Place;
#[cfg(feature = "own")]
use crate::own::backup;

const BACKUP: &str = "write it like `backup to shop.backup`";
const RESTORE: &str = "write it like `restore shop.backup`";

/// Does what the words behind the name of the program say, and stops. Without such words, the
/// server starts.
pub fn tool(name: &str, place: &Place) {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let done = match words[..] {
        ["backup", "to", file] => make(name, place, Path::new(file)),
        ["backup", ..] => Err(BACKUP.into()),
        ["restore", file] => put_back(name, place, file),
        ["restore", ..] => Err(RESTORE.into()),
        _ => return,
    };
    match done {
        Ok(said) => {
            println!("{said}");
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}

fn other(name: &str) -> String {
    format!("{name} is not a MartekoDB here, and only that one has this. Use the backups of the database itself")
}

#[cfg_attr(not(feature = "own"), allow(unused_variables))]
fn make(name: &str, place: &Place, file: &Path) -> Result<String, String> {
    match place {
        #[cfg(feature = "own")]
        Place::Marteko(_) => backup::of_folder(&crate::database::own_folder(name), file).map(|size| backup::made(file, size)),
        #[cfg(feature = "own-azure")]
        Place::MartekoAzure(address) => {
            let mut snapshot = backup::of_azure(address, name)?;
            backup::to_file(file, &mut || snapshot.next())
        }
        #[cfg(feature = "own-far")]
        Place::MartekoFar(address) => {
            let server = crate::own::far::Server::new(address)?;
            let mut pieces = server.backup();
            backup::to_file(file, &mut || pieces.next().transpose())
        }
        _ => Err(other(name)),
    }
}

#[cfg_attr(not(feature = "own"), allow(unused_variables))]
fn put_back(name: &str, place: &Place, file: &str) -> Result<String, String> {
    match place {
        #[cfg(feature = "own")]
        Place::Marteko(_) => backup::to_folder(&backup::Place::read(file)?, &crate::database::own_folder(name)).map(|r| r.to_string()),
        #[cfg(feature = "own-azure")]
        Place::MartekoAzure(address) => backup::to_azure(&backup::Place::read(file)?, address, name, Path::new("")).map(|r| r.to_string()),
        Place::MartekoFar(_) => {
            Err("other apps can use this database too. Stop the server of the database, and run `martekodb restore` there".into())
        }
        _ => Err(other(name)),
    }
}
