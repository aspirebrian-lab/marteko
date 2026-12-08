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
use crate::question::{ColumnKind, Value, What};

use super::host::{Asked, HIDDEN, Host, No, Seen, allowed, in_unit, planned, reads, wrong};
use super::plan::{Plan, Row};
use super::query::Query;
use super::state::State;
use super::users::{self, User};
use super::view::View;
use super::{Connection, Store, wire};

type Named<'a> = Vec<(&'a str, ColumnKind)>;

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
        let Asked { query, values } = (self.words)(words, with, &lists).map_err(wrong)?;
        allowed(user, query.what, &query.list)?;
        let list = lists.iter().find(|l| l.name == query.list).ok_or_else(|| wrong(format!("there is no list `{}`", query.list)))?;
        let answer = self.do_it(&self.store(), &query, &values, list)?;
        if !reads(query.what) {
            let words = words.lines().map(str::trim).collect::<Vec<_>>().join("; ");
            log(Level::Info, format_args!("{}: {words}", user.name), &[name]);
        }
        Ok(answer)
    }

    fn do_it(&self, store: &Arc<Store>, query: &Query, values: &[Value], list: &Seen) -> Result<String, No> {
        let find = |state: &State| -> Done<Rc<Plan>> {
            let plan = planned(state, query)?;
            plan.fits(values)?;
            Ok(plan)
        };
        let named = |name| (name, list.fields.iter().find(|(n, ..)| n == name).map_or(ColumnKind::Whole, |(_, kind, _)| *kind));
        let rows = |names: Named| {
            let mut out = String::from("[");
            Connection::new(store).ask_with(find, values, |row| item(&mut out, row, &names))?;
            out.push(']');
            Ok(out)
        };
        let one = |show: fn(i64) -> String| {
            let mut out = String::new();
            Connection::new(store).ask_with(find, values, |row| out = show(row.whole(0)))?;
            Ok(out)
        };
        match query.what {
            What::Items => rows([named("id")].into_iter().chain(query.columns.iter().map(|n| named(n))).collect()),
            What::Groups => rows([named(&query.by), ("count", ColumnKind::Whole)].into_iter().chain(query.sums.iter().map(|n| named(n))).collect()),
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

/// Adds one item as JSON. A password is never in it.
fn item(out: &mut String, row: &Row, names: &[(&str, ColumnKind)]) {
    out.push_str(if out.ends_with('}') { ",{" } else { "{" });
    for (i, (name, kind)) in names.iter().enumerate().filter(|(_, (_, kind))| *kind != ColumnKind::Password) {
        if !out.ends_with('{') {
            out.push(',');
        }
        _ = write!(out, "{}:", Json::from(*name));
        _ = match row.view(i) {
            View::Null => write!(out, "null"),
            View::Whole(n) => write!(out, "{n}"),
            View::Real(n) => write!(out, "{}", Json::Number(n)),
            View::Boolean(b) => write!(out, "{b}"),
            // It is JSON already.
            View::Text(text) if matches!(kind, ColumnKind::List | ColumnKind::Type) && json::parse(text).is_ok() => write!(out, "{text}"),
            View::Text(text) => write!(out, "{}", Json::from(text)),
        };
    }
    out.push('}');
}
