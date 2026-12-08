//! What people ask a MartekoDB server: words go in, and JSON comes back.
//!
//! ```text
//! { "ask": "from pens\nwhere colour is wanted", "with": { "wanted": "red" } }
//! ```

use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Arc;

use marteko::json::{self, Json};

use crate::link::Done;
use crate::log::{Level, log};
use crate::question::{ColumnKind, Most, Value, What};

use super::host::{Asked, HIDDEN, Host, No, Seen, Show, allowed, in_unit, planned, reads, wrong};
use super::plan::{Plan, Row};
use super::query::Query;
use super::state::State;
use super::users::{self, User};
use super::view::View;
use super::{Connection, Store, wire};

impl Host {
    /// The lists that someone can do something with.
    fn seen(&self, user: &User) -> Vec<Seen> {
        let rights = &user.rights;
        let can = |list: &str| [&rights.read, &rights.add, &rights.change, &rights.remove].iter().any(|l| l.has(list));
        Connection::new(&self.store()).with_state(|state| {
            let lists = state.lists.iter().map(|l| &l.shape).filter(|s| !s.name.starts_with(HIDDEN) && can(&s.name));
            lists.map(|shape| Seen {
                name: shape.name.clone(),
                fields: shape.fields.iter().filter(|f| !f.gone).map(|f| (f.name.clone(), f.kind, f.optional)).collect(),
            }).collect()
        })
    }

    /// `{ "pens": { "colour": "Text" } }`
    pub(super) fn show_lists(&self, user: &User) -> String {
        let field = |(name, kind, optional): &(String, ColumnKind, bool)| {
            let kind = format!("{}{}", if *optional { "optional " } else { "" }, wire::kind_name(*kind));
            (name.clone(), Json::String(kind))
        };
        Json::object(self.seen(user).iter().map(|l| (l.name.clone(), Json::object(l.fields.iter().map(field))))).to_string()
    }

    pub(super) fn show_users(&self, user: &User) -> Result<String, No> {
        may_change_users(user)?;
        let users = self.users()?.iter().map(User::to_string).collect::<Vec<_>>().join("\n\n");
        Ok(Json::object([("users", Json::String(users))]).to_string())
    }

    pub(super) fn ask_in_words(&self, user: &User, body: &[u8]) -> Result<String, No> {
        let how = || wrong("ask like this: { \"ask\": \"from pens\", \"with\": { } }");
        let body = std::str::from_utf8(body).ok().and_then(|b| json::parse(b).ok()).ok_or_else(how)?;
        let words = body.get("ask").as_str().ok_or_else(how)?.trim();
        let with: &[(String, Json)] = match body.get("with") {
            Json::Null => &[],
            Json::Object(with) => with,
            _ => return Err(how()),
        };
        let name = ("user", &user.name as &dyn crate::log::Value);
        if words.starts_with("user ") {
            may_change_users(user)?;
            let users = users::read(words).map_err(wrong)?;
            let names = users.iter().map(|u| u.name.clone()).collect::<Vec<_>>().join(", ");
            let keys = self.put_users(users, false)?;
            log(Level::Info, format_args!("{} changed the users {names}", user.name), &[name]);
            let keys = Json::object(keys.into_iter().map(|(name, key)| (name, Json::String(key))));
            return Ok(Json::object([("keys", keys)]).to_string());
        }
        if let Some(gone) = words.strip_prefix("remove user ").map(str::trim) {
            may_change_users(user)?;
            self.remove_user(gone)?;
            log(Level::Info, format_args!("{} removed the user {gone}", user.name), &[name]);
            return Ok("{\"removed\":1}".into());
        }
        let lists = self.seen(user);
        let Asked { query, values, show } = (self.words)(words, with, &lists).map_err(wrong)?;
        allowed(user, query.what, &query.list)?;
        let list = lists.iter().find(|l| l.name == query.list).ok_or_else(|| wrong(format!("there is no list `{}`", query.list)))?;
        let answer = self.do_it(&self.store(), &query, &values, &show, list)?;
        if !reads(query.what) {
            log(Level::Info, format_args!("{}: {}", user.name, without_texts(words)), &[name]);
        }
        Ok(answer)
    }

    fn do_it(&self, store: &Arc<Store>, query: &Query, values: &[Value], show: &Show, list: &Seen) -> Result<String, No> {
        let find = |state: &State| -> Done<Rc<Plan>> {
            let plan = planned(state, query)?;
            plan.fits(values)?;
            Ok(plan)
        };
        let kind = |name: &String| list.fields.iter().find(|(n, ..)| n == name).map_or(ColumnKind::Whole, |(_, kind, _)| *kind);
        // Every row starts with an id, or with what is the same in a group and how many there are.
        let rows = |first: &[ColumnKind], others: &[String]| {
            let kinds: Vec<ColumnKind> = first.iter().copied().chain(others.iter().map(kind)).collect();
            let mut out = String::from("[");
            Connection::new(store).ask_with(find, values, |row| {
                if out.len() > 1 {
                    out.push(',');
                }
                item(&mut out, row, show, &kinds);
            })?;
            out.push(']');
            // `find` gives the item itself, or nothing.
            Ok(match query.most {
                Most::One if out == "[]" => "null".into(),
                Most::One => out[1..out.len() - 1].to_string(),
                _ => out,
            })
        };
        let one = |show: fn(i64) -> String| {
            let mut out = String::new();
            Connection::new(store).ask_with(find, values, |row| out = show(row.whole(0)))?;
            Ok(out)
        };
        match query.what {
            What::Items => rows(&[ColumnKind::Whole], &query.columns),
            What::Groups => rows(&[kind(&query.by), ColumnKind::Whole], &query.sums),
            What::Count => one(|n| n.to_string()),
            What::Any => one(|n| (n != 0).to_string()),
            What::Add => {
                let id = in_unit(store, |c| {
                    let plan = c.with_state(find)?;
                    Ok(self.add(c, &plan, values)?)
                })?;
                Ok(format!("{{\"id\":{id}}}"))
            }
            what => {
                let count = in_unit(store, |c| {
                    let plan = c.with_state(find)?;
                    c.change_one(&plan, values)?;
                    Ok(c.work.changes.len())
                })?;
                Ok(format!("{{\"{}\":{count}}}", if what == What::RemoveAll { "removed" } else { "changed" }))
            }
        }
    }
}

fn may_change_users(user: &User) -> Result<(), No> {
    if user.rights.users { Ok(()) } else { Err(No(403, format!("`{}` cannot do this: it needs the right `can change users`", user.name))) }
}

/// The question on one line, for the log. What someone stores is not for the log: it can be a
/// password, or about a person.
fn without_texts(words: &str) -> String {
    let mut out = String::new();
    let (mut text, mut escaped) = (false, false);
    for c in words.chars() {
        match c {
            '\n' => {
                text = false;
                out.truncate(out.trim_end().len());
                out.push_str("; ");
            }
            '"' if !escaped => {
                text = !text;
                out.push_str(if text { "\"..." } else { "\"" });
            }
            _ if text => {}
            ' ' if out.ends_with(' ') => {}
            c if c.is_control() => {}
            _ => out.push(c),
        }
        escaped = text && c == '\\' && !escaped;
    }
    out
}

#[test]
fn texts_stay_out_of_the_log() {
    let words = "from pens\r\n  where colour is \"re\\\"d\"\n    set price to 0, note to \"\"";
    assert_eq!(without_texts(words), "from pens; where colour is \"...\"; set price to 0, note to \"...\"");
}

/// Adds one row as JSON.
fn item(out: &mut String, row: &Row, show: &Show, kinds: &[ColumnKind]) {
    let value = |at: usize, out: &mut String| {
        _ = match row.view(at) {
            // Nobody has to see it, also when it is unreadable.
            _ if kinds[at] == ColumnKind::Password => write!(out, "null"),
            View::Null => write!(out, "null"),
            View::Whole(n) => write!(out, "{n}"),
            View::Real(n) => write!(out, "{}", Json::Number(n)),
            View::Boolean(b) => write!(out, "{b}"),
            // It is JSON already.
            View::Text(text) if matches!(kinds[at], ColumnKind::List | ColumnKind::Type) && json::parse(text).is_ok() => write!(out, "{text}"),
            View::Text(text) => write!(out, "{}", Json::from(text)),
        };
    };
    match show {
        Show::One(at) => value(*at, out),
        Show::Fields(fields) => {
            for (i, (name, at)) in fields.iter().enumerate() {
                _ = write!(out, "{}{}:", if i == 0 { '{' } else { ',' }, Json::from(name.as_str()));
                value(*at, out);
            }
            out.push('}');
        }
    }
}
