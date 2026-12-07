//! `log in user`, `log out` and `needs: User user where admin`.
//!
//! Who can log in is in a list of the database. So every request sees what is in
//! that list now: whoever is removed from it, or is not an admin any more, notices
//! that at once.

use super::*;
use crate::parser::{Answer, AnswerKind, Needs, PathPart};

/// `log in` and `log out` change a cookie, and only `answer post` may do that: a
/// browser can load an address without anyone asking for it.
pub(in super::super) fn check_answer(answer: &Answer) -> Result<(), Error> {
    if let Some(needs) = &answer.function.needs
        && let Some(tok) = answer.path.iter().find_map(|p| match p {
            PathPart::Input(n, tok) if *n == needs.name => Some(tok),
            _ => None,
        })
    {
        return Err(tok_err(tok, format!("`{}` is who is logged in, and not a part of the address", needs.name))
            .help("give one of them another name"));
    }
    if answer.kind == AnswerKind::Post {
        return Ok(());
    }
    let mut found = None;
    let mut on_stmt = |s: &Stmt| {
        if let Stmt::Log { tok, .. } = s {
            found.get_or_insert_with(|| tok.clone());
        }
    };
    usage::visit_stmts(&answer.function.body, &mut on_stmt, &mut |_| {});
    match found {
        Some(tok) => Err(tok_err(&tok, "only `answer post` can log someone in or out")
            .help("a browser can load an address by itself, but it only posts when someone asks for it")),
        None => Ok(()),
    }
}

impl Compiler {
    /// The list of the database that says who can log in.
    fn login_list(&self, ty: &Type, tok: &Token) -> Result<(String, String), Error> {
        let shown = ty.show();
        let lists = self.database.iter().flat_map(|d| &d.lists);
        let mut lists = lists.filter(|(_, item)| *item == shown);
        let Some(list) = lists.next() else {
            let own = matches!(ty, Type::Named(n, _) if self.types.contains_key(n));
            let example = if own { shown.as_str() } else { "User" };
            return Err(tok_err(tok, format!("{} cannot log in, because it is not in the database", a(&shown)))
                .help(format!(
                    "put `List of {example} {}s` below your `database`, and log in someone from that list",
                    lower_first(example)
                )));
        };
        if let Some((other, _)) = lists.next() {
            let message = format!("`{}` and `{other}` are both lists of {shown}, so who can log in?", list.0);
            return Err(tok_err(tok, message).help("give one of the lists its own `type`"));
        }
        Ok(list.clone())
    }

    /// `log in user` and `log out`
    pub(in super::super) fn log(
        &mut self,
        user: Option<&Expr>,
        tok: &Token,
        pad: &str,
    ) -> Result<String, Error> {
        if self.starts_with != "answer" {
            let what = if user.is_some() { "log in" } else { "log out" };
            return Err(tok_err(tok, format!("`{what}` belongs in `answer post`"))
                .help("only an answer knows which visitor it is for; give the user back with `returns:`, and do this in the answer"));
        }
        let Some(user) = user else {
            if self.database.is_none() {
                return Err(tok_err(tok, "without a database nobody can log in, so nobody can log out")
                    .help("describe who can log in with `type User`, and keep them in a `database`"));
            }
            return Ok(format!("{pad}::blast_server::log_out(&self.{DATA});\n"));
        };
        let (code, ty) = match self.borrowable(user) {
            Some(found) => found,
            None => self.expr(user, None)?,
        };
        let (list, _) = self.login_list(&ty, &user.tok)?;
        Ok(format!("{pad}::blast_server::log_in(&self.{DATA}, {list:?}, ({code}).id);\n"))
    }

    /// `needs: User user where admin`: Rust code that finds the user, or says why
    /// the visitor may not come in.
    pub(in super::super) fn needs(&mut self, needs: &Needs, ty: &Type) -> Result<String, Error> {
        let (list, item) = self.login_list(ty, &needs.tok)?;
        let sql = format!(
            "{} WHERE \"id\" = (SELECT \"user\" FROM \"blast:logins\" WHERE \"token\" = ? AND \"list\" = '{list}' AND \"until\" > ?)",
            self.select_from(&list, &item)
        );
        let allowed = match &needs.cond {
            None => String::new(),
            Some(cond) => {
                // Only the fields of the user: nothing else is known yet.
                let scopes = std::mem::replace(&mut self.scopes, vec![HashMap::new()]);
                let code = self.item_condition(ty, cond);
                self.scopes = scopes;
                let (v, code) = code?;
                format!("let {v} = &__user; if !({code}) {{ return Err(::blast_server::Problem::not_allowed()); }} ")
            }
        };
        Ok(format!(
            "Some(|__kept: &::blast_server::Kept<{SERVER}>, __token| {{ let __db = __kept.read().{DATA}.clone(); let __user: {item} = ::blast_server::visitor(&__db, {sql:?}, __token)?; {allowed}Ok(Box::new(__user)) }})"
        ))
    }
}
