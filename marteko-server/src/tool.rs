//! `marteko backup to shop.backup`: the program does that itself, because it knows where its
//! database is and how to log in there. So this also works where there is only the program:
//! `shop backup to shop.backup`.

use std::path::Path;

use crate::database::Database;
use crate::moves;
use crate::place::Place;
use crate::question::Table;
#[cfg(feature = "own")]
use crate::own::backup;

const BACKUP: &str = "write it like `backup to shop.backup`";
const RESTORE: &str = "write it like `restore shop.backup`";
const EXPORT: &str = "write it like `export to shop-data`, or `export to shop-data as csv`";
const IMPORT: &str = "write it like `import from shop-data`";

/// Does what the words behind the name of the program say, and stops. Without such words, the
/// server starts.
pub fn tool(name: &str, lists: &'static [Table], place: &Place) {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let done = match words[..] {
        ["backup", "to", file] => make(name, place, Path::new(file)),
        ["backup", ..] => Err(BACKUP.into()),
        ["restore", file] => put_back(name, place, file),
        ["restore", ..] => Err(RESTORE.into()),
        ["export", "to", folder] => export(name, lists, place, Path::new(folder), false),
        ["export", "to", folder, "as", "csv"] => export(name, lists, place, Path::new(folder), true),
        ["export", ..] => Err(EXPORT.into()),
        ["import", "from", folder] => import(name, lists, place, Path::new(folder)),
        ["import", ..] => Err(IMPORT.into()),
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
    format!("{name} is not a MartekoDB here, and only that one has this. Use the backups of the database itself, or `marteko export`")
}

/// The same lists. Those that `without` says do not get their first items.
fn lists_without(lists: &'static [Table], without: &dyn Fn(&str) -> bool) -> Vec<Table> {
    lists.iter().map(|l| Table { start: l.start.filter(|_| !without(l.name)), ..*l }).collect()
}

fn export(name: &str, lists: &'static [Table], place: &Place, folder: &Path, csv: bool) -> Result<String, String> {
    #[cfg(feature = "own")]
    if matches!(place, Place::Marteko(_) | Place::MartekoAzure(..) | Place::MartekoFar(_)) {
        let copy = Copy::make(name, place)?;
        let db = Database::open_own(&copy.0, &lists_without(lists, &|_| true), None).map_err(|e| e.text)?;
        return moves::export(&db, lists, folder, csv);
    }
    is_there(name, place)?;
    // Without lists, nothing there changes.
    moves::export(&Database::open(name, &[], place), lists, folder, csv)
}

/// Whoever only looks must not make an empty one.
pub(crate) fn is_there(name: &str, place: &Place) -> Result<(), String> {
    let file = Path::new(&std::env::var("MARTEKO_DATA").unwrap_or_default()).join(format!("{name}.db"));
    if matches!(place, Place::Sqlite) && !file.exists() {
        return Err(format!("there is no database at {} yet", file.display()));
    }
    Ok(())
}

fn import(name: &str, lists: &'static [Table], place: &Place, folder: &Path) -> Result<String, String> {
    let files = moves::files(lists, folder)?;
    let db = Database::open(name, &lists_without(lists, &|name| files.iter().any(|(l, _)| l.name == name)), place);
    moves::import(&db, &files)
}

/// A MartekoDB as it was at one moment. Nobody has to stop for it.
#[cfg(feature = "own")]
struct Copy(std::path::PathBuf);

#[cfg(feature = "own")]
impl Copy {
    fn make(name: &str, place: &Place) -> Result<Copy, String> {
        let copy = Copy(crate::database::own_folder(&format!("{name}-copy-{}", std::process::id())));
        let file = copy.file();
        make(name, place, &file)?;
        backup::to_folder(&backup::Place::File(file.clone()), &copy.0)?;
        let _ = std::fs::remove_file(file);
        Ok(copy)
    }

    fn file(&self) -> std::path::PathBuf {
        self.0.with_extension("backup")
    }
}

#[cfg(feature = "own")]
impl Drop for Copy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.file());
        // The threads of the database can be busy with it for a moment.
        for _ in 0..50 {
            if std::fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        eprintln!("warning: there is a copy of the data in {}. Remove it yourself", self.0.display());
    }
}

#[cfg_attr(not(feature = "own"), allow(unused_variables))]
fn make(name: &str, place: &Place, file: &Path) -> Result<String, String> {
    match place {
        #[cfg(feature = "own")]
        Place::Marteko(_) => backup::of_folder(&crate::database::own_folder(name), file).map(|size| backup::made(file, size)),
        #[cfg(feature = "own-azure")]
        Place::MartekoAzure(address, _) => {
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
        Place::MartekoAzure(address, _) => backup::to_azure(&backup::Place::read(file)?, address, name, Path::new("")).map(|r| r.to_string()),
        Place::MartekoFar(_) => {
            Err("other apps can use this database too. Stop the server of the database, and run `martekodb restore` there".into())
        }
        _ => Err(other(name)),
    }
}
