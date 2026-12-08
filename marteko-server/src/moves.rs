//! `marteko export to shop-data` and `marteko import from shop-data`: everything goes to files
//! that others can read too, and from there to a database of any kind.
//!
//! There is one file for every list, `pens.json` or `pens.csv`. Both have everything: ids, and
//! also what is left of a password. Import never changes what is there already. So when it
//! stops halfway, it can be done again.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fmt::Write as _;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use marteko::json::{self, Json};

use crate::database::{Database, MAX_TRIES};
use crate::link::{Done, Link, Row};
use crate::question::{Column, ColumnKind, Compare, Most, Question, Side, Table, Test, Value, What};
use crate::sql::Dialect;

/// So many items at once.
const MANY: i64 = 1000;

type Items<'a> = &'a mut dyn FnMut(Vec<Value<'static>>) -> Result<(), String>;

fn at(path: &Path) -> impl Fn(std::io::Error) -> String {
    let path = path.display().to_string();
    move |e| format!("{path}: {e}")
}

fn at_once(list: &'static Table) -> &'static Question {
    const AFTER: &[Test] = &[Test::Compare(Compare::MoreThan, Side::Field("id"), Side::Given, ColumnKind::Whole)];
    // Once for every list, in a program that stops after this.
    Box::leak(Box::new(Question { tests: AFTER, most: Most::Given, ..Question::new(What::Items, list) }))
}

pub(crate) fn cell(row: &Row, i: usize, kind: ColumnKind) -> Value<'static> {
    match kind {
        _ if row.is_null(i) => Value::Null,
        ColumnKind::Whole => Value::Whole(row.whole(i)),
        ColumnKind::Decimal => Value::Real(row.real(i)),
        ColumnKind::Boolean => Value::Boolean(row.whole(i) != 0),
        _ => Value::Text(row.text(i).into_owned().into()),
    }
}

/// Gives every item of a list, in the order of the ids.
fn each_item(link: &mut Link, list: &'static Table, on: Items) -> Result<(), String> {
    let (q, mut last) = (at_once(list), 0);
    loop {
        let mut found = Vec::new();
        let ids = [ColumnKind::Whole].into_iter().chain(list.columns.iter().map(|c| c.kind));
        let kinds: Vec<ColumnKind> = ids.collect();
        link.ask(q, &[Value::Whole(last), Value::Whole(MANY)], |row| {
            found.push(kinds.iter().enumerate().map(|(i, kind)| cell(row, i, *kind)).collect::<Vec<_>>());
        }).map_err(|e| format!("cannot read `{}`: {}", list.name, e.text))?;
        let count = found.len() as i64;
        for item in found {
            if let Value::Whole(id) = item[0] {
                last = id;
            }
            on(item)?;
        }
        if count < MANY {
            return Ok(());
        }
    }
}

fn counted(count: u64) -> String {
    format!("{count} {}", if count == 1 { "item" } else { "items" })
}

// ----------------------------------------------------------------------
// Export
// ----------------------------------------------------------------------

/// Writes every list to a file in this folder. Gives what to tell about it.
pub(crate) fn export(db: &Database, lists: &'static [Table], folder: &Path, csv: bool) -> Result<String, String> {
    std::fs::create_dir_all(folder).map_err(at(folder))?;
    let path = |list: &Table, end: &str| folder.join(format!("{}.{end}", list.name));
    for list in lists {
        if let Some(there) = ["json", "csv"].map(|end| path(list, end)).into_iter().find(|p| p.exists()) {
            return Err(format!("{} is there already. Choose another folder", there.display()));
        }
    }
    let mut link = db.take(false).map_err(|e| e.text)?;
    // Everything as it was at one moment, also when others go on. SQL Server would keep those
    // waiting, and MongoDB stops after a minute.
    let one_moment = matches!(link.dialect(), Dialect::Sqlite | Dialect::Postgres);
    match link.dialect() {
        Dialect::Sqlite => link.run_once("BEGIN", |_| {}),
        Dialect::Postgres => link.begin(false),
        _ => Ok(()),
    }.map_err(|e| e.text)?;
    let mut said = String::new();
    let done = lists.iter().try_for_each(|list| {
        let end = if csv { "csv" } else { "json" };
        let (path, making) = (path(list, end), path(list, &format!("{end}.new")));
        let count = write_list(&mut link, list, &making, csv);
        let count = count.and_then(|count| std::fs::rename(&making, &path).map(|()| count).map_err(at(&path)));
        if count.is_err() {
            let _ = std::fs::remove_file(&making);
        }
        _ = writeln!(said, "  {}: {}", path.display(), counted(count?));
        Ok(())
    });
    if one_moment {
        let _ = link.rollback();
    }
    db.give_back(link, false);
    done.map(|()| format!("{said}Everything is in these files, also what is secret: keep them safe."))
}

fn write_list(link: &mut Link, list: &'static Table, path: &Path, csv: bool) -> Result<u64, String> {
    let mut file = BufWriter::new(File::create(path).map_err(at(path))?);
    let names: Vec<&str> = names(list).collect();
    let mut line = if csv { names.join(",") + "\r\n" } else { "[".into() };
    let mut count = 0;
    each_item(link, list, &mut |item| {
        if csv {
            for (i, value) in item.iter().enumerate() {
                line.push_str(if i == 0 { "" } else { "," });
                csv_cell(&mut line, value);
            }
            line.push_str("\r\n");
        } else {
            line.push_str(if count == 0 { "\n{" } else { ",\n{" });
            for (i, (name, value)) in names.iter().zip(&item).enumerate() {
                let kept_as_json = i > 0 && matches!(list.columns[i - 1].kind, ColumnKind::List | ColumnKind::Type);
                _ = write!(line, "{}\"{name}\":", if i == 0 { "" } else { "," });
                _ = match value {
                    Value::Null => write!(line, "null"),
                    Value::Whole(n) => write!(line, "{n}"),
                    Value::Real(n) => write!(line, "{n}"),
                    Value::Boolean(b) => write!(line, "{b}"),
                    Value::Text(text) if kept_as_json => write!(line, "{text}"),
                    Value::Text(text) => write!(line, "{}", Json::from(&**text)),
                };
            }
            line.push('}');
        }
        count += 1;
        file.write_all(line.as_bytes()).map_err(at(path))?;
        line.clear();
        Ok(())
    })?;
    if !csv {
        line.push_str("\n]\n");
    }
    file.write_all(line.as_bytes()).map_err(at(path))?;
    file.into_inner().map_err(|e| at(path)(e.into_error()))?.sync_all().map_err(at(path))?;
    Ok(count)
}

/// Nothing between two commas is no value. A Text without anything in it has quotes.
fn csv_cell(out: &mut String, value: &Value) {
    _ = match value {
        Value::Null => Ok(()),
        Value::Whole(n) => write!(out, "{n}"),
        Value::Real(n) => write!(out, "{n}"),
        Value::Boolean(b) => write!(out, "{b}"),
        Value::Text(t) if t.is_empty() || t.contains([',', ';', '"', '\n', '\r']) || t.trim().len() < t.len() => {
            write!(out, "\"{}\"", t.replace('"', "\"\""))
        }
        Value::Text(t) => write!(out, "{t}"),
    };
}

fn names(list: &Table) -> impl Iterator<Item = &'static str> + use<> {
    ["id"].into_iter().chain(list.columns.iter().map(|c| c.name))
}

// ----------------------------------------------------------------------
// Import
// ----------------------------------------------------------------------

/// The file of every list that has one.
pub(crate) fn files(lists: &'static [Table], folder: &Path) -> Result<Vec<(&'static Table, PathBuf)>, String> {
    let mut found: Vec<(&Table, PathBuf)> = Vec::new();
    let mut all: Vec<PathBuf> = std::fs::read_dir(folder).map_err(at(folder))?.flatten().map(|f| f.path()).collect();
    all.sort();
    for path in all {
        if !path.extension().is_some_and(|end| end == "json" || end == "csv") {
            continue;
        }
        let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or_default();
        let Some(list) = lists.iter().find(|l| l.name == name) else {
            let names: Vec<&str> = lists.iter().map(|l| l.name).collect();
            return Err(format!("{}: the program has no list `{name}`. It has these: {}", path.display(), names.join(", ")));
        };
        if found.iter().any(|(other, _)| other.name == name) {
            return Err(format!("{}: `{name}` has two files. Keep one", path.display()));
        }
        found.push((list, path));
    }
    match found.is_empty() {
        true => Err(format!("there are no files in {}. A list `pens` has the file pens.json or pens.csv", folder.display())),
        false => Ok(found),
    }
}

/// First looks whether everything fits, and only then adds it.
pub(crate) fn import(db: &Database, files: &[(&'static Table, PathBuf)]) -> Result<String, String> {
    let mut there = Vec::new();
    for (list, path) in files {
        let mut link = db.take(false).map_err(|e| e.text)?;
        let mut known = HashMap::new();
        each_item(&mut link, list, &mut |item| {
            known.insert(id_of(&item), hash(&item));
            Ok(())
        })?;
        db.give_back(link, false);
        let mut seen = std::collections::HashSet::new();
        read_list(list, path, &mut |item| {
            let id = id_of(&item);
            if id.is_some() && !seen.insert(id) {
                return Err(format!("the id {} is here twice", id.unwrap_or_default()));
            }
            match known.get(&id) {
                Some(other) if id.is_some() && *other != hash(&item) => Err(format!(
                    "the database has another item with the id {}. Import does not change what is there already",
                    id.unwrap_or_default()
                )),
                _ => Ok(()),
            }
        })?;
        there.push(known);
    }
    let mut said = String::new();
    for ((list, path), known) in files.iter().zip(there) {
        let q: &'static Question = Box::leak(Box::new(Question::new(What::Add, list)));
        let (mut waiting, mut count, mut same) = (Vec::new(), 0, 0);
        read_list(list, path, &mut |item| {
            if id_of(&item).is_some_and(|id| known.contains_key(&Some(id))) {
                same += 1;
                return Ok(());
            }
            count += 1;
            waiting.push(item);
            if waiting.len() as i64 == MANY { add(db, q, &mut waiting) } else { Ok(()) }
        })?;
        add(db, q, &mut waiting)?;
        let same = if same == 0 { String::new() } else { format!(", and {same} that were there already") };
        _ = writeln!(said, "  {}: {}{same}", list.name, counted(count));
    }
    Ok(said.trim_end().into())
}

fn id_of(item: &[Value]) -> Option<i64> {
    if let Value::Whole(id) = item[0] { Some(id) } else { None }
}

fn hash(item: &[Value]) -> u64 {
    let mut out = DefaultHasher::new();
    for value in item {
        match value {
            Value::Null => 0.hash(&mut out),
            Value::Whole(n) => (1, n).hash(&mut out),
            // 0 and -0 are the same number, and not every database keeps the difference.
            Value::Real(n) => (2, (n + 0.0).to_bits()).hash(&mut out),
            Value::Boolean(b) => (3, b).hash(&mut out),
            Value::Text(t) => (4, t).hash(&mut out),
        }
    }
    out.finish()
}

/// All of these together, or none of them.
fn add(db: &Database, q: &'static Question, items: &mut Vec<Vec<Value<'static>>>) -> Result<(), String> {
    let once = |link: &mut Link, tries: u32| -> Done<()> {
        link.begin(tries > 1)?;
        items.iter().try_for_each(|item| link.add(q, item).map(drop))?;
        link.commit()
    };
    for tries in 0.. {
        let mut link = db.take(true).map_err(|e| e.text)?;
        let done = once(&mut link, tries);
        if done.is_err() {
            let _ = link.rollback();
        }
        db.give_back(link, true);
        match done {
            Ok(()) => break,
            Err(e) if e.again && tries < MAX_TRIES => {}
            Err(e) => return Err(format!("cannot add to `{}`: {}", q.table.name, e.text)),
        }
    }
    items.clear();
    Ok(())
}

/// A value as it is in a file.
enum Raw {
    Json(String),
    /// What it says, and whether it had quotes.
    Csv(String, bool),
}

/// Gives every item in a file, with the values in the order of the list.
fn read_list(list: &'static Table, path: &Path, on: Items) -> Result<(), String> {
    let file = BufReader::new(File::open(path).map_err(at(path))?);
    let mut number = 0;
    let mut item = |fields: Vec<(String, Raw)>| {
        number += 1;
        read_item(list, fields).and_then(&mut *on).map_err(|e| format!("item {number}: {e}"))
    };
    let csv = path.extension().is_some_and(|end| end == "csv");
    let mut bytes = Bytes { file, line: 1, next: None };
    let done = if csv { read_csv(&mut bytes, &mut item) } else { read_json(&mut bytes, &mut item) };
    done.map_err(|e| format!("{}, line {}, {e}", path.display(), bytes.line))
}

fn read_item(list: &Table, fields: Vec<(String, Raw)>) -> Result<Vec<Value<'static>>, String> {
    const ID: Column = Column { name: "id", kind: ColumnKind::Whole, optional: true };
    let mut out: Vec<Option<Value>> = names(list).map(|_| None).collect();
    for (name, raw) in fields {
        let place = names(list).position(|n| n == name).ok_or_else(|| format!("`{}` has no field `{name}`", list.name))?;
        if out[place].is_some() {
            return Err(format!("`{name}` is here twice"));
        }
        out[place] = Some(read_value(if place == 0 { &ID } else { &list.columns[place - 1] }, raw)?);
    }
    if matches!(out[0], Some(Value::Whole(..=0))) {
        return Err("an id is 1 or more".into());
    }
    let columns = [&ID].into_iter().chain(list.columns);
    out.into_iter().zip(columns).map(|(value, column)| match value {
        Some(value) => Ok(value),
        None if column.optional => Ok(Value::Null),
        None => Err(format!("there is no `{}`", column.name)),
    }).collect()
}

fn read_value(column: &Column, raw: Raw) -> Result<Value<'static>, String> {
    let (name, kind) = (column.name, column.kind);
    let is_text = matches!(kind, ColumnKind::Text | ColumnKind::Password);
    let text = match raw {
        Raw::Json(text) if text == "null" => None,
        Raw::Json(text) if is_text => match json::parse(&text) {
            Ok(Json::String(text)) => Some(text),
            _ => return Err(format!("`{name}` is not a text")),
        },
        Raw::Json(text) => Some(text),
        // What is empty is no value, unless it must have one.
        Raw::Csv(text, quotes) if text.is_empty() && !quotes && (column.optional || kind != ColumnKind::Text) => None,
        Raw::Csv(text, _) => Some(if is_text { text } else { text.trim().to_string() }),
    };
    let Some(text) = text else {
        return if column.optional { Ok(Value::Null) } else { Err(format!("`{name}` has no value")) };
    };
    let value = match kind {
        ColumnKind::Whole => text.parse().ok().map(Value::Whole),
        ColumnKind::Decimal => text.parse().ok().filter(|n: &f64| n.is_finite()).map(Value::Real),
        ColumnKind::Boolean => text.to_ascii_lowercase().parse().ok().map(Value::Boolean),
        ColumnKind::Text => return Ok(Value::Text(text.into())),
        // As it is would be something that everyone can read, and that never fits.
        ColumnKind::Password if !text.starts_with("pbkdf2-") => {
            return Err(format!("`{name}` is not a password as `marteko export` writes it"));
        }
        ColumnKind::Password => return Ok(Value::Text(text.into())),
        // As the program itself writes it, so the same is always the same.
        ColumnKind::List | ColumnKind::Type => {
            let json = json::parse(&text).ok().filter(|j| kind == ColumnKind::Type || matches!(j, Json::Array(_)));
            json.map(|j| Value::Text(j.to_string().into()))
        }
    };
    let wanted = match kind {
        ColumnKind::Whole => "a whole number",
        ColumnKind::Decimal => "a number",
        ColumnKind::Boolean => "true or false",
        ColumnKind::List => "a list in JSON",
        _ => "JSON",
    };
    value.ok_or_else(|| format!("`{name}` is not {wanted}"))
}

/// A file, byte by byte.
struct Bytes {
    file: BufReader<File>,
    line: usize,
    next: Option<u8>,
}

impl Bytes {
    fn peek(&mut self) -> Result<Option<u8>, String> {
        if self.next.is_none() {
            let there = self.file.fill_buf().map_err(|e| e.to_string())?.first().copied();
            if there.is_some() {
                self.file.consume(1);
            }
            self.next = there;
        }
        Ok(self.next)
    }

    fn take(&mut self) -> Result<Option<u8>, String> {
        let byte = self.peek()?;
        self.next = None;
        self.line += usize::from(byte == Some(b'\n'));
        Ok(byte)
    }

    /// The first byte that is not a space.
    fn word(&mut self) -> Result<Option<u8>, String> {
        while self.peek()?.is_some_and(|b| b.is_ascii_whitespace()) {
            self.take()?;
        }
        self.peek()
    }

    /// Some programs start a file with this.
    fn skip_mark(&mut self) -> Result<(), String> {
        if self.peek()? == Some(0xEF) {
            for _ in 0..3 {
                self.take()?;
            }
        }
        Ok(())
    }
}

fn text(bytes: Vec<u8>) -> Result<String, String> {
    String::from_utf8(bytes).map_err(|_| "this is not UTF-8. Save the file as that".into())
}

type Fields<'a> = &'a mut dyn FnMut(Vec<(String, Raw)>) -> Result<(), String>;

/// A list of objects. Only one of them is in memory at a time, and numbers stay exact.
fn read_json(bytes: &mut Bytes, on: Fields) -> Result<(), String> {
    let wrong = || "this is not a list of items in JSON, like [{\"id\":1}]".to_string();
    let expect = |bytes: &mut Bytes, wanted: &[u8]| -> Result<u8, String> {
        let found = bytes.word()?.filter(|b| wanted.contains(b)).ok_or_else(wrong)?;
        bytes.take()?;
        Ok(found)
    };
    bytes.skip_mark()?;
    expect(bytes, b"[")?;
    if bytes.word()? == Some(b']') {
        bytes.take()?;
    } else {
        loop {
            expect(bytes, b"{")?;
            let mut fields = Vec::new();
            if bytes.word()? == Some(b'}') {
                bytes.take()?;
            } else {
                loop {
                    let Ok(Json::String(name)) = json::parse(&json_value(bytes)?) else { return Err(wrong()) };
                    expect(bytes, b":")?;
                    let value = json_value(bytes)?;
                    json::parse(&value).map_err(|_| wrong())?;
                    fields.push((name, Raw::Json(value)));
                    if expect(bytes, b",}")? == b'}' {
                        break;
                    }
                }
            }
            on(fields)?;
            if expect(bytes, b",]")? == b']' {
                break;
            }
        }
    }
    if bytes.word()?.is_some() { Err(wrong()) } else { Ok(()) }
}

/// Everything until the comma or the bracket after it.
fn json_value(bytes: &mut Bytes) -> Result<String, String> {
    let (mut out, mut deep, mut quoted, mut escaped) = (Vec::new(), 0, false, false);
    bytes.word()?;
    while let Some(b) = bytes.peek()? {
        if !quoted && deep == 0 && matches!(b, b',' | b'}' | b']' | b':') {
            break;
        }
        match b {
            b'"' if !escaped => quoted = !quoted,
            b'{' | b'[' if !quoted => deep += 1,
            b'}' | b']' if !quoted => deep -= 1,
            _ => {}
        }
        escaped = quoted && b == b'\\' && !escaped;
        out.push(b);
        bytes.take()?;
    }
    Ok(text(out)?.trim_end().into())
}

/// The first line has the names. The Excel of many countries writes `;` instead of `,`.
fn read_csv(bytes: &mut Bytes, on: Fields) -> Result<(), String> {
    bytes.skip_mark()?;
    let mut between = None;
    let first = csv_line(bytes, &mut between)?.ok_or("the first line has the names of the fields, and this file is empty")?;
    let names: Vec<String> = first.into_iter().map(|(name, _)| name.trim().to_string()).collect();
    let mut between = Some(between.unwrap_or(b','));
    while let Some(cells) = csv_line(bytes, &mut between)? {
        // An empty line.
        if names.len() > 1 && matches!(&cells[..], [(text, false)] if text.is_empty()) {
            continue;
        }
        if cells.len() != names.len() {
            return Err(format!("there are {} values here, and {} names in the first line", cells.len(), names.len()));
        }
        on(names.iter().cloned().zip(cells).map(|(name, (text, quotes))| (name, Raw::Csv(text, quotes))).collect())?;
    }
    Ok(())
}

/// The values of one line, and which of them had quotes. `between`: what is between two values.
/// `None`: the first one of `,` and `;` says it.
fn csv_line(bytes: &mut Bytes, between: &mut Option<u8>) -> Result<Option<Vec<(String, bool)>>, String> {
    if bytes.peek()?.is_none() {
        return Ok(None);
    }
    let mut cells = Vec::new();
    loop {
        let (mut cell, mut quotes) = (Vec::new(), false);
        if bytes.peek()? == Some(b'"') {
            quotes = true;
            bytes.take()?;
            loop {
                match bytes.take()? {
                    Some(b'"') if bytes.peek()? == Some(b'"') => cell.extend(bytes.take()?),
                    Some(b'"') => break,
                    Some(b) => cell.push(b),
                    None => return Err("a text starts with a quote here, and it does not end".into()),
                }
            }
        }
        let end = loop {
            match bytes.take()? {
                Some(b @ (b',' | b';')) if between.is_none_or(|other| other == b) => {
                    *between = Some(b);
                    break false;
                }
                Some(b'\n') | None => break true,
                Some(b'\r') if matches!(bytes.peek()?, Some(b'\n') | None) => {}
                Some(_) if quotes => return Err("there is something behind the quote at the end of a text".into()),
                Some(b) => cell.push(b),
            }
        };
        cells.push((text(cell)?, quotes));
        if end {
            return Ok(Some(cells));
        }
    }
}
