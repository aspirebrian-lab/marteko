//! `app.settings`: what is different on every computer, for every environment.
//!
//! ```text
//! environments: dev, prd
//!
//! secrets
//!     prd = azure "https://my-vault.vault.azure.net"
//!
//! database ShopData
//!     dev = sqlite
//!     prd = postgres secret "shop-database"
//!
//! settings Mail
//!     Text url = "http://localhost:2525"
//!         prd = "https://api.mail.com"
//!     Secret key = secret "mail-key"
//! ```
//!
//! `app.local.settings` has values for your own computer only, and no types.

use super::*;

pub const FILE: &str = "app.settings";
pub const LOCAL_FILE: &str = "app.local.settings";

/// The file `app.settings`.
#[derive(Clone, Debug)]
pub struct SettingsFile {
    /// The first one is for your own computer. Empty: it is the same everywhere.
    pub environments: Vec<(String, Token)>,
    /// The address of the vault, for every environment (or once, without those).
    pub vaults: Vec<Option<String>>,
    pub groups: Vec<SettingsDef>,
    pub database: Option<DatabasePlace>,
}

/// `database ShopData`: where it is. Without this, it is a file.
#[derive(Clone, Debug)]
pub struct DatabasePlace {
    pub name: String,
    pub tok: Token,
    /// For every environment, like `vaults`.
    pub places: Vec<PlaceDef>,
}

#[derive(Clone, Debug)]
pub struct PlaceDef {
    pub kind: DatabaseKind,
    /// It can also come from outside.
    pub address: Option<SettingValue>,
    /// `memory at most: 500 MB`, in megabytes.
    pub memory: Option<i64>,
    pub backup: Option<BackupDef>,
}

/// `backup: every day at 03:00 to "D:/backups"`, and `keep: 7 days` below it.
#[derive(Clone, Debug)]
pub struct BackupDef {
    pub when: EveryWhen,
    /// `to azure`
    pub azure: bool,
    /// A folder, or the address of a container.
    pub to: SettingValue,
    /// So many days. `None`: for ever.
    pub keep: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DatabaseKind {
    Sqlite,
    Postgres,
    SqlServer,
    MongoDb,
    /// MartekoDB, in a folder.
    Marteko,
    /// The same, in Azure Blob Storage.
    MartekoAzure,
    /// A server of its own, for more apps.
    MartekoFar,
}

/// `settings Mail`. Its fields are also a `type`, in `Program::types`.
#[derive(Clone, Debug)]
pub struct SettingsDef {
    pub name: String,
    /// For every field: its value in every environment, like `vaults`.
    pub values: Vec<Vec<Option<SettingValue>>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SettingValue {
    /// As text: `5000`, `true`, or what was between the quotes.
    Is(String),
    /// `secret "mail-key"`: its name in the vault.
    Secret(String),
}

/// A value in `app.local.settings`.
#[derive(Clone, Debug)]
pub struct LocalSetting {
    pub group: (String, Token),
    pub name: (String, Token),
    pub value: Token,
    /// With a minus before it.
    pub minus: bool,
}

pub fn is_settings(file: &str) -> bool {
    file.ends_with(".settings")
}

/// Reads one of the two files.
pub(crate) fn parse(file: &str, lines: &[Line]) -> Result<Program, Error> {
    let mut program = Program::default();
    match file {
        FILE => {
            let (settings, types) = parse_settings(lines)?;
            program.settings = Some(settings);
            program.types = types;
        }
        LOCAL_FILE => program.local_settings = parse_local(lines)?,
        _ => {
            return Err(Error::new(1, 1, 1, format!("Marteko does not read {file}")).help(format!(
                "every environment goes in {FILE}; what is only for your own computer goes in {LOCAL_FILE}"
            )));
        }
    }
    Ok(program)
}

fn at_start(line: &Line) -> Result<(), Error> {
    if line.indent == 0 {
        return Ok(());
    }
    Err(Error::new(line.number, 1, line.indent, "this line does not belong to the line above it")
        .help("remove spaces at the start of this line"))
}

/// The lines right below line `i - 1`. All of them have the same indentation, or
/// more when they belong to one of these lines.
fn children(lines: &[Line], i: usize, parent: &Line) -> Result<usize, Error> {
    let end = child_block_range(lines, i, parent.indent);
    match lines[i..end].iter().find(|l| l.indent < lines[i].indent) {
        None => Ok(end),
        Some(l) => Err(Error::new(
            l.number,
            1,
            l.indent,
            "this line is indented differently from the lines above it",
        )
        .help(format!("use {} spaces, like the other lines in this block", lines[i].indent))),
    }
}

fn parse_settings(lines: &[Line]) -> Result<(SettingsFile, Vec<TypeDef>), Error> {
    let mut environments: Option<Vec<(String, Token)>> = None;
    let mut vaults = None;
    let mut database: Option<DatabasePlace> = None;
    let mut groups: Vec<SettingsDef> = Vec::new();
    let mut types = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = &lines[i];
        at_start(line)?;
        let first = &line.tokens[0];
        let mut c = Cursor::new(&line.tokens, line.number);
        if first.is("environments") {
            if environments.is_some() {
                return Err(tok_error(first, "the environments are here twice").help("keep one line"));
            }
            if i > 0 {
                return Err(tok_error(first, "this must be the first line")
                    .help("the lines above it have to know which environments there are"));
            }
            environments = Some(parse_environments(&mut c)?);
            i += 1;
        } else if first.is("secrets") {
            if vaults.is_some() {
                return Err(tok_error(first, "`secrets` is here twice").help("keep one, with every environment below it"));
            }
            c.next();
            let names = environments.as_deref().unwrap_or(&[]);
            i += 1;
            let given = parse_values(lines, &mut i, line, &mut c, names, &mut parse_vault, &mut nothing_below)?;
            if given.iter().all(Option::is_none) {
                return Err(tok_error(first, "this says nothing about where the secrets are")
                    .help("write `secrets = azure \"https://my-vault.vault.azure.net\"`, or one for every environment, below it"));
            }
            vaults = Some(given);
        } else if first.is("database") {
            if let Some(other) = &database {
                return Err(tok_error(first, format!("the place of {} is here already", other.name))
                    .help("a server has one database; put every environment below it"));
            }
            let names = environments.as_deref().unwrap_or(&[]);
            database = Some(parse_place_of(lines, &mut i, names)?);
        } else if first.is("settings") {
            let names = environments.as_deref().unwrap_or(&[]);
            let (group, def) = parse_group(lines, &mut i, names)?;
            groups.push(group);
            types.push(def);
        } else {
            let e = tok_error(first, "this has no meaning in a settings file");
            let words = ["settings", "secrets", "environments", "database"];
            return Err(match first.word().and_then(|w| closest(w, words)) {
                Some(s) => e.help(format!("did you mean `{s}`?")),
                None => e.help("settings have a name, and are below it: `settings Mail`, and then `Text url = \"...\"`, indented"),
            });
        }
    }
    let environments = environments.unwrap_or_default();
    let vaults = vaults.unwrap_or_else(|| vec![None; environments.len().max(1)]);
    Ok((SettingsFile { environments, vaults, groups, database }, types))
}

/// `environments: dev, tst, prd`
fn parse_environments(c: &mut Cursor) -> Result<Vec<(String, Token)>, Error> {
    const EXAMPLE: &str = "write it like `environments: dev, tst, prd`; the first one is for your own computer";
    c.next();
    c.expect(&Tok::Colon, "`:`").map_err(|e| e.help(EXAMPLE))?;
    let mut names: Vec<(String, Token)> = Vec::new();
    loop {
        let (name, tok) = c
            .word_any()
            .map_err(|e| e.say("expected the name of an environment here").help(EXAMPLE))?;
        if names.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) {
            return Err(tok_error(&tok, format!("`{name}` is here twice")).help("remove one"));
        }
        names.push((name, tok));
        if !c.eat(&Tok::Comma) {
            break;
        }
    }
    c.end()?;
    Ok(names)
}

/// `azure "https://my-vault.vault.azure.net"`
fn parse_vault(c: &mut Cursor) -> Result<String, Error> {
    const EXAMPLE: &str = "write `azure` and the address of the Key Vault: `azure \"https://my-vault.vault.azure.net\"`";
    if !c.eat_word("azure") {
        let other = c.peek().is_some_and(|t| t.is("aws") || t.is("google"));
        let message = if other { "Marteko reads secrets from Azure only, for now" } else { "expected `azure` here" };
        return Err(c.error(message).help(EXAMPLE));
    }
    let tok = c.peek().cloned();
    let address = plain_text(c, EXAMPLE)?;
    let tok = tok.expect("there was a text");
    let host = address.strip_prefix("https://").map(|h| h.strip_suffix('/').unwrap_or(h));
    let fits = |h: &str| {
        h.contains('.') && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    };
    match host.filter(|h| fits(h)) {
        Some(host) => Ok(format!("https://{host}")),
        None => Err(tok_error(&tok, "this is not the address of a Key Vault").help(
            "copy the \"Vault URI\" from Azure, like \"https://my-vault.vault.azure.net\"",
        )),
    }
}

/// `database ShopData`, with where it is in every environment.
fn parse_place_of(lines: &[Line], i: &mut usize, environments: &[(String, Token)]) -> Result<DatabasePlace, Error> {
    let header = &lines[*i];
    let mut c = Cursor::new(&header.tokens, header.number);
    c.next();
    let (name, tok) = c
        .type_name()
        .map_err(|e| e.say("expected the name of the database here").help("write it like `database ShopData`"))?;
    *i += 1;
    if let Some(line) = lines.get(*i).filter(|l| l.indent > 0 && l.tokens[0].is("List")) {
        return Err(tok_error(&line.tokens[0], "here is only where the database is")
            .help("its lists belong in a .mko file"));
    }
    let given = parse_values(lines, i, header, &mut c, environments, &mut parse_place, &mut below_place)?;
    let places = given.iter().enumerate().map(|(at, place)| {
        place.clone().ok_or_else(|| match environments.get(at) {
            Some((place, _)) => tok_error(&tok, format!("where is {name} for {place}?"))
                .help(format!("add `{place} = {SQLITE}` below it, or `{place} = {FAR}`")),
            None => tok_error(&tok, format!("where is {name}?"))
                .help(format!("write `database {name} = {SQLITE}`, or `database {name} = {FAR}`")),
        })
    });
    let places = places.collect::<Result<_, _>>()?;
    Ok(DatabasePlace { name, tok, places })
}

const SQLITE: &str = "sqlite";
const FAR: &str = "postgres secret \"shop-database\"";

/// `sqlite`, `postgres secret "shop-database"`, `marteko azure "https://..."` or
/// `marteko "https://..."`. There are more kinds than these.
fn parse_place(c: &mut Cursor) -> Result<PlaceDef, Error> {
    let kind = match c.peek().and_then(Token::word) {
        Some("sqlite") => DatabaseKind::Sqlite,
        Some("postgres") => DatabaseKind::Postgres,
        Some("sql") => DatabaseKind::SqlServer,
        Some("mongodb") => DatabaseKind::MongoDb,
        Some("marteko") => DatabaseKind::Marteko,
        other => {
            let others = ["mysql", "cosmos", "cosmosdb", "dynamodb", "oracle"];
            let message = match other {
                Some(w) if others.contains(&w.to_ascii_lowercase().as_str()) => format!("Marteko does not know {w} yet"),
                _ => "expected a kind of database here".into(),
            };
            let e = c.error(message);
            return Err(match other.and_then(|w| closest(w, ["sqlite", "postgres", "mongodb", "marteko"])) {
                Some(s) => e.help(format!("did you mean `{s}`?")),
                None => e.help("it can be `sqlite`, `postgres`, `sql server`, `mongodb` or `marteko`"),
            });
        }
    };
    c.next();
    if kind == DatabaseKind::SqlServer && !c.eat_word("server") {
        return Err(c.error("expected `server` here").help("write `sql server`, also for Azure SQL"));
    }
    if c.peek().is_none() {
        return Ok(PlaceDef { kind, address: None, memory: None, backup: None });
    }
    if kind == DatabaseKind::Sqlite {
        return Err(c.error("SQLite has no address")
            .help("it is a file, in the folder that MARTEKO_DATA names; write only `sqlite`"));
    }
    if kind == DatabaseKind::Marteko && c.peek().is_some_and(|t| t.is("secret") || matches!(t.tok, Tok::Str(_))) {
        let address = Some(parse_far(c)?);
        return Ok(PlaceDef { kind: DatabaseKind::MartekoFar, address, memory: None, backup: None });
    }
    if kind == DatabaseKind::Marteko {
        let address = Some(parse_cloud(c)?);
        return Ok(PlaceDef { kind: DatabaseKind::MartekoAzure, address, memory: None, backup: None });
    }
    let tok = c.peek().cloned().expect("there is more");
    let value = parse_value(c, "Text")?;
    if let SettingValue::Is(address) = &value
        && has_password(address)
    {
        return Err(tok_error(&tok, "there is a password in this address, and others can read this file")
            .help(format!("put it in the vault, and its name here: `secret \"shop-database\"`; for your own computer, leave it out here, and put it in {LOCAL_FILE}: the name of the database, and below it `address = \"...\"`")));
    }
    Ok(PlaceDef { kind, address: Some(value), memory: None, backup: None })
}

/// A line that says more about a place.
fn below_place(place: &mut PlaceDef, line: &Line) -> Result<bool, Error> {
    Ok(parse_memory(place, line)? || parse_backup(place, line)?)
}

/// `backup: every day at 03:00 to "D:/backups"`, or `keep: 7 days`. An environment can also have
/// one of these names, but that has no colon.
fn parse_backup(place: &mut PlaceDef, line: &Line) -> Result<bool, Error> {
    const EXAMPLE: &str = "write it like `backup: every day at 03:00 to \"D:/backups\"`, or `backup: every 6 hours to azure \"https://shop.blob.core.windows.net/backups\"`";
    const KEEP: &str = "write it like `keep: 7 days`";
    let first = &line.tokens[0];
    if !(first.is("backup") || first.is("keep")) || line.tokens.get(1).is_none_or(|t| t.tok != Tok::Colon) {
        return Ok(false);
    }
    let mut c = Cursor::new(&line.tokens, line.number);
    c.pos = 2;
    if first.is("keep") {
        let Some(backup) = &mut place.backup else {
            return Err(tok_error(first, "this says how long to keep a backup, and there is none").help(format!("put the backup above it. {EXAMPLE}")));
        };
        if backup.keep.is_some() {
            return Err(tok_error(first, "`keep:` is here twice").help("keep one line"));
        }
        let Some(Tok::Number(days @ 1..=100_000)) = c.peek().map(|t| &t.tok) else {
            return Err(c.error("expected a whole number from 1 to 100000 here").help(KEEP));
        };
        c.next();
        if !c.eat_word(if *days == 1 { "day" } else { "days" }) {
            return Err(c.error(if *days == 1 { "expected `day` here" } else { "expected `days` here" }).help(KEEP));
        }
        c.end()?;
        backup.keep = Some(*days);
        return Ok(true);
    }
    match place.kind {
        DatabaseKind::Marteko | DatabaseKind::MartekoAzure => {}
        DatabaseKind::MartekoFar => {
            return Err(tok_error(first, "the server of this database makes its own backups")
                .help("remove this line, and set MARTEKO_BACKUP for that server"));
        }
        _ => {
            return Err(tok_error(first, "this database has its own backups")
                .help("only `marteko` has this setting; remove this line"));
        }
    }
    if place.backup.is_some() {
        return Err(tok_error(first, "the backup is here twice").help("keep one line"));
    }
    c.expect_word("every").map_err(|e| e.help(EXAMPLE))?;
    let start = c.peek().cloned();
    let (when, _) = every_when(&mut c, EXAMPLE)?;
    if let (EveryWhen::Seconds(..60), Some(start)) = (when, start) {
        return Err(tok_error(&start, "there can be one backup in a minute").help(EXAMPLE));
    }
    c.expect_word("to").map_err(|e| e.help(EXAMPLE))?;
    let azure = c.peek().is_some_and(|t| t.is("azure"));
    let to = if azure {
        parse_container(&mut c, "backup: every day at 03:00 to")?
    } else {
        let tok = c.peek().cloned();
        let folder = plain_text(&mut c, EXAMPLE)?;
        if let Some(tok) = tok.filter(|_| folder.trim().is_empty() || folder.contains("://")) {
            let message = if folder.contains("://") { "this is not a folder" } else { "this folder has no name" };
            return Err(tok_error(&tok, message).help(EXAMPLE));
        }
        SettingValue::Is(folder)
    };
    c.end()?;
    place.backup = Some(BackupDef { when, azure, to, keep: None });
    Ok(true)
}

/// Does this line start with `memory at`? An environment can have the name `memory`.
fn is_memory(line: &Line) -> bool {
    line.tokens[0].is("memory") && line.tokens.get(1).is_some_and(|t| t.is("at"))
}

/// `memory at most: 500 MB`, below the place it is about.
fn parse_memory(place: &mut PlaceDef, line: &Line) -> Result<bool, Error> {
    const EXAMPLE: &str = "write it like `memory at most: 500 MB`, or `2 GB`";
    if !is_memory(line) {
        return Ok(false);
    }
    let first = &line.tokens[0];
    match place.kind {
        DatabaseKind::Marteko => {}
        DatabaseKind::MartekoAzure => {
            return Err(tok_error(first, "in Azure Blob Storage, all data is still in memory, so it cannot have a limit")
                .help("remove this line; only `marteko`, in a folder, can have more data than memory"));
        }
        _ => {
            return Err(tok_error(first, "this database has its own memory")
                .help("only `marteko` has this setting; remove this line"));
        }
    }
    if place.memory.is_some() {
        return Err(tok_error(first, "the memory is here twice").help("keep one line"));
    }
    let mut c = Cursor::new(&line.tokens, line.number);
    for word in ["memory", "at", "most"] {
        c.expect_word(word).map_err(|e| e.help(EXAMPLE))?;
    }
    c.expect(&Tok::Colon, "`:` after the label").map_err(|e| e.help(EXAMPLE))?;
    let tok = c.peek().cloned();
    let Some((tok, count)) = tok.and_then(|t| if let Tok::Number(n) = t.tok { Some((t, n)) } else { None }) else {
        return Err(c.error("expected a whole number here").help(EXAMPLE));
    };
    c.next();
    let Some((_, size)) = [("MB", 1), ("GB", 1024)].into_iter().find(|(word, _)| c.eat_word(word)) else {
        return Err(c.error("expected `MB` or `GB` here").help(EXAMPLE));
    };
    c.end()?;
    let memory = count.saturating_mul(size);
    if !(16..=10_000 * 1024).contains(&memory) {
        return Err(tok_error(&tok, "this must be from 16 MB to 10000 GB").help(EXAMPLE));
    }
    place.memory = Some(memory);
    Ok(true)
}

fn nothing_below<T>(_: &mut T, _: &Line) -> Result<bool, Error> {
    Ok(false)
}

/// `azure "https://shop.blob.core.windows.net/data"`, or `azure secret "shop-data"`
fn parse_cloud(c: &mut Cursor) -> Result<SettingValue, Error> {
    if !c.peek().is_some_and(|t| t.is("azure")) {
        const EXAMPLE: &str = "write `marteko azure \"https://shop.blob.core.windows.net/data\"`: the address of a container in Azure Blob Storage";
        let other = c.peek().and_then(Token::word).is_some_and(|w| ["aws", "s3", "google", "gcp"].contains(&w));
        return Err(match other {
            true => c.error("Marteko keeps its own database in a folder or in Azure only, for now").help(EXAMPLE),
            false => c.error("expected `azure`, an address or nothing here").help(format!("only `marteko` is a folder on this computer; for a server of its own, write its address in quotes; for the cloud, {EXAMPLE}")),
        });
    }
    parse_container(c, "marteko")
}

/// The same. `before`: what is in front of it, for a message.
fn parse_container(c: &mut Cursor, before: &str) -> Result<SettingValue, Error> {
    let example = format!("write `{before} azure \"https://shop.blob.core.windows.net/data\"`: the address of a container in Azure Blob Storage");
    c.next();
    let Some(tok) = c.peek().cloned() else {
        return Err(c.error("expected the address here").help(example));
    };
    let value = parse_value(c, "Text")?;
    if let SettingValue::Is(address) = &value {
        // Whoever has this can change everything in it.
        if address.contains("sig=") {
            return Err(tok_error(&tok, "there is a key in this address, and others can read this file")
                .help(format!("put the address in the vault, and its name here: `{before} azure secret \"shop-data\"`")));
        }
        let rest = address.strip_prefix("https://").or_else(|| address.strip_prefix("http://")).unwrap_or("");
        if rest.split('/').filter(|p| !p.is_empty()).count() < 2 || address.contains('?') {
            return Err(tok_error(&tok, "this is not the address of a container").help(example));
        }
    }
    Ok(value)
}

/// `"https://shopdata.example.com?app=..."`, or `secret "shop-database"`
fn parse_far(c: &mut Cursor) -> Result<SettingValue, Error> {
    let tok = c.peek().cloned().expect("there is an address");
    let value = parse_value(c, "Text")?;
    if let SettingValue::Is(address) = &value {
        if has_password(address) {
            return Err(tok_error(&tok, "there is a key in this address, and others can read this file")
                .help(format!("put the address in the vault, and its name here: `marteko secret \"shop-database\"`; for your own computer, put it in {LOCAL_FILE}: the name of the database, and below it `address = \"...\"`")));
        }
        if address.contains(".blob.core.windows.net") {
            return Err(tok_error(&tok, "this is a container in Azure Blob Storage, and not a server").help("write `azure` before it: `marteko azure \"https://...\"`"));
        }
        if !address.starts_with("https://") && !address.starts_with("http://") {
            return Err(tok_error(&tok, "this is not the address of a MartekoDB server").help("it looks like \"https://shopdata.example.com?app=...\""));
        }
        if !address.contains("?app=") && !address.contains("&app=") {
            return Err(tok_error(&tok, "this does not say how the app logs in")
                .help("in Azure: put `?app=` behind it, with the id of the app registration of the database; elsewhere, the address has a key in it, so put it in the vault: `marteko secret \"shop-database\"`"));
        }
    }
    Ok(value)
}

/// `postgres://me:password@server/shop`, or `Server=...;Password=...`
fn has_password(address: &str) -> bool {
    let lower = address.to_ascii_lowercase().replace(' ', "");
    let login = address.split_once("://").and_then(|(_, rest)| rest.rsplit_once('@'));
    login.is_some_and(|(login, _)| login.contains(':')) || lower.contains("password=") || lower.contains("pwd=")
}

/// A text without `{...}` in it.
fn plain_text(c: &mut Cursor, help: &str) -> Result<String, Error> {
    match c.peek().map(|t| (t, &t.tok)) {
        Some((t, Tok::Str(parts))) => {
            c.next();
            text_of(t, parts)
        }
        _ => Err(c.error("expected a text in quotes here").help(help)),
    }
}

fn text_of(tok: &Token, parts: &[StrPart]) -> Result<String, Error> {
    match parts {
        [StrPart::Text(text)] => Ok(text.clone()),
        _ => Err(tok_error(tok, "a setting is a fixed text, so nothing can be filled in")
            .help("write `\\{` for a real brace")),
    }
}

/// `= value` behind something, and `prd = value` below it. Gives the value in every
/// environment. `below` reads a line that says more about a value, when it can.
fn parse_values<T: Clone>(
    lines: &[Line],
    i: &mut usize,
    header: &Line,
    c: &mut Cursor,
    environments: &[(String, Token)],
    read: &mut dyn FnMut(&mut Cursor) -> Result<T, Error>,
    below: &mut dyn FnMut(&mut T, &Line) -> Result<bool, Error>,
) -> Result<Vec<Option<T>>, Error> {
    let mut everywhere = if c.eat(&Tok::Equals) { Some(read(c)?) } else { None };
    c.end()?;
    let mut given: Vec<Option<T>> = vec![None; environments.len().max(1)];
    let end = children(lines, *i, header)?;
    let indent = lines.get(*i).map_or(0, |l| l.indent);
    // The one that a line further in is about.
    let mut last = None;
    while *i < end {
        let line = &lines[*i];
        let value = if line.indent == indent { everywhere.as_mut() } else { last.and_then(|at: usize| given[at].as_mut()) };
        if let Some(value) = value
            && below(value, line)?
        {
            *i += 1;
            continue;
        }
        if line.indent != indent {
            return Err(Error::new(line.number, 1, line.indent, "this line is indented too far")
                .help("an environment and its value are on one line: `prd = ...`"));
        }
        let mut c = Cursor::new(&line.tokens, line.number);
        let (name, tok) = c
            .word_any()
            .map_err(|e| e.say("expected the name of an environment here"))?;
        let Some(at) = environments.iter().position(|(n, _)| *n == name) else {
            let e = tok_error(&tok, format!("there is no environment `{name}`"));
            if environments.is_empty() {
                return Err(e.help(format!("name them on the first line of this file: `environments: dev, {name}`")));
            }
            let names: Vec<&str> = environments.iter().map(|(n, _)| n.as_str()).collect();
            return Err(match closest(&name, names.iter().copied()) {
                Some(s) => e.help(format!("did you mean `{s}`?")),
                None => e.help(format!("the first line of this file names them: {}", names.join(", "))),
            });
        };
        c.expect(&Tok::Equals, "`=`").map_err(|e| e.help(format!("write `{name} = ...`")))?;
        if given[at].is_some() {
            return Err(tok_error(&tok, format!("`{name}` has a value already")).help("remove one"));
        }
        given[at] = Some(read(&mut c)?);
        last = Some(at);
        c.end()?;
        *i += 1;
    }
    Ok(given.into_iter().map(|v| v.or_else(|| everywhere.clone())).collect())
}

/// `settings Mail`, and a setting on every line below it.
fn parse_group(
    lines: &[Line],
    i: &mut usize,
    environments: &[(String, Token)],
) -> Result<(SettingsDef, TypeDef), Error> {
    let header = &lines[*i];
    let mut c = Cursor::new(&header.tokens, header.number);
    c.next();
    let (name, tok) = c
        .type_name()
        .map_err(|e| e.say("expected a name with a capital letter here").help("write it like `settings Mail`"))?;
    c.end()?;
    *i += 1;
    let end = children(lines, *i, header)?;
    if end == *i {
        return Err(tok_error(&tok, format!("settings {name} is empty"))
            .help("put every setting below it, indented: `Text url = \"https://...\"`"));
    }
    let mut fields: Vec<Field> = Vec::new();
    let mut values = Vec::new();
    while *i < end {
        let line = &lines[*i];
        let mut c = Cursor::new(&line.tokens, line.number);
        let ty = c.type_expr().map_err(|e| match line.tokens.get(1) {
            Some(t) if t.tok == Tok::Equals && line.tokens[0].word().is_some() => {
                let word = line.tokens[0].word().unwrap_or_default();
                e.say("this setting has no type").help(format!("write `Text {word} = ...`"))
            }
            _ => e,
        })?;
        let kind = ty.show();
        if !["Text", "Number", "Decimal", "Boolean", "Secret"].contains(&kind.as_str()) {
            return Err(tok_error(ty.token(), format!("{kind} is not a type for a setting"))
                .help("a setting is a Text, a Number, a Decimal, a Boolean or a Secret"));
        }
        let (field, field_tok) = c.name("a name for this setting")?;
        if fields.iter().any(|f| f.name.eq_ignore_ascii_case(&field)) {
            return Err(tok_error(&field_tok, format!("{name} has a setting `{field}` already"))
                .help("pick another name"));
        }
        *i += 1;
        let given = parse_values(lines, i, line, &mut c, environments, &mut |c| parse_value(c, &kind), &mut nothing_below)?;
        // Only your own computer can have its secrets somewhere else.
        let elsewhere = usize::from(kind == "Secret" && !environments.is_empty());
        if let Some(at) = given.iter().skip(elsewhere).position(Option::is_none) {
            let place = environments.get(at + elsewhere).map(|(n, _)| n);
            let example = match kind.as_str() {
                "Text" => "\"...\"",
                "Secret" => "secret \"its-name-in-the-vault\"",
                "Boolean" => "false",
                _ => "1",
            };
            return Err(match place {
                Some(place) => tok_error(&field_tok, format!("`{field}` has no value for {place}"))
                    .help(format!("add `{place} = {example}` below it, or give it one value for every environment: `{kind} {field} = {example}`")),
                None => tok_error(&field_tok, format!("`{field}` has no value"))
                    .help(format!("write `{kind} {field} = {example}`")),
            });
        }
        values.push(given);
        fields.push(Field {
            ty,
            name: field,
            tok: field_tok,
            optional: false,
            comment: line.comment.clone(),
            rules: Vec::new(),
        });
    }
    let def = TypeDef {
        name: name.clone(),
        tok,
        type_params: Vec::new(),
        fields,
        comment: header.comment.clone(),
    };
    Ok((SettingsDef { name, values }, def))
}

/// What is behind `=`, for a setting of this type.
fn parse_value(c: &mut Cursor, kind: &str) -> Result<SettingValue, Error> {
    if c.eat_word("secret") {
        let tok = c.peek().cloned();
        let name = plain_text(c, "write the name it has in the vault: `secret \"mail-key\"`")?;
        let fits = (1..=127).contains(&name.len())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !fits {
            return Err(tok_error(&tok.expect("there was a text"), "this cannot be the name of a secret")
                .help("a name in Key Vault has only letters, digits and `-`, like \"mail-key\""));
        }
        return Ok(SettingValue::Secret(name));
    }
    let minus = c.eat(&Tok::Minus);
    let Some(tok) = c.next() else {
        return Err(c.error("expected a value here"));
    };
    if kind == "Secret" {
        return Err(tok_error(tok, "a Secret is never in this file, because others can read it").help(
            format!("write its name in the vault, like `secret \"mail-key\"`; for your own computer, put it in {LOCAL_FILE}"),
        ));
    }
    Ok(SettingValue::Is(value_text(tok, minus, kind)?))
}

/// A value as text, when it fits the type.
pub(crate) fn value_text(tok: &Token, minus: bool, kind: &str) -> Result<String, Error> {
    let sign = if minus { "-" } else { "" };
    match (kind, &tok.tok) {
        ("Text" | "Secret", Tok::Str(parts)) if !minus => text_of(tok, parts),
        ("Number" | "Decimal", Tok::Number(n)) => Ok(format!("{sign}{n}")),
        ("Decimal", Tok::Decimal(n)) => Ok(format!("{sign}{n}")),
        ("Boolean", Tok::Word(w)) if !minus && (w == "true" || w == "false") => Ok(w.clone()),
        _ => Err(tok_error(tok, format!("this is not a {kind}")).help(match kind {
            "Text" | "Secret" => "put it in quotes, like \"https://api.mail.com\"",
            "Number" => "write a whole number, like 100, without quotes",
            "Decimal" => "write a number, like 2.5, without quotes",
            _ => "write `true` or `false`, without quotes",
        })),
    }
}

/// `Mail`, and `key = "..."` below it.
fn parse_local(lines: &[Line]) -> Result<Vec<LocalSetting>, Error> {
    let mut out: Vec<LocalSetting> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let header = &lines[i];
        at_start(header)?;
        let mut c = Cursor::new(&header.tokens, header.number);
        c.eat_word("settings");
        let group = c.type_name().map_err(|e| {
            e.say("expected the name of some settings here")
                .help("write `Mail`, and below it, indented: `key = \"...\"`")
        })?;
        c.end()?;
        i += 1;
        let end = children(lines, i, header)?;
        while i < end {
            let line = &lines[i];
            let mut c = Cursor::new(&line.tokens, line.number);
            if let [_, _, t, ..] = &line.tokens[..]
                && t.tok == Tok::Equals
            {
                return Err(c.error("the type is known already").help(format!("{FILE} has it; write only the name and the value")));
            }
            let name = c.name("the name of a setting")?;
            c.expect(&Tok::Equals, "`=`")
                .map_err(|e| e.help(format!("write `{} = ...`", name.0)))?;
            if c.peek().is_some_and(|t| t.is("secret")) {
                return Err(c.error("this file has the secret itself")
                    .help(format!("write it in quotes; `secret` belongs in {FILE}")));
            }
            let minus = c.eat(&Tok::Minus);
            let Some(value) = c.next().cloned() else {
                return Err(c.error("expected a value here"));
            };
            c.end()?;
            if out.iter().any(|s| s.group.0 == group.0 && s.name.0 == name.0) {
                return Err(tok_error(&name.1, format!("`{}` is here twice", name.0)).help("remove one"));
            }
            out.push(LocalSetting { group: group.clone(), name, value, minus });
            i += 1;
        }
    }
    Ok(out)
}

/// `uses: Mail mail` looks like a service. Puts the settings apart.
pub(crate) fn mark_settings(programs: &mut [(String, Program)]) {
    let groups: Vec<String> = programs
        .iter()
        .filter_map(|(_, p)| p.settings.as_ref())
        .flat_map(|s| s.groups.iter().map(|g| g.name.clone()))
        .collect();
    if groups.is_empty() {
        return;
    }
    let split = |uses: &mut Vec<Field>, settings: &mut Vec<Field>| {
        let is = |f: &Field| groups.contains(&f.ty.show());
        settings.extend(uses.iter().filter(|f| is(f)).cloned());
        uses.retain(|f| !is(f));
    };
    for (_, p) in programs {
        for f in p.blocks_mut() {
            split(&mut f.uses, &mut f.settings);
        }
        for d in &mut p.classes {
            split(&mut d.uses, &mut d.settings);
        }
    }
}
