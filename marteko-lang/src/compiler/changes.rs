//! `from pens`, `where ...`, and then `set sold to true` or `remove`.
//!
//! It first finds out what fits and what the new values are, and only then changes something:
//! so a change never decides about the next one. A database does all of it itself when it
//! understands the `where`, and the new value is the same for every item: see
//! `database/questions.rs`.

use super::*;

/// What `set` gives a field.
pub(super) struct NewValue {
    pub field: String,
    pub ty: Type,
    /// Rust code. When it is not `fixed`, it uses `item`.
    pub code: String,
    pub item: String,
    /// The same for every item, so it is worked out once.
    pub fixed: bool,
}

impl NewValue {
    /// The line that works it out once.
    pub fn once(&self, at: usize) -> String {
        if self.fixed { format!("let __new{at}: {} = {}; ", self.ty.rust(), self.code) } else { String::new() }
    }
}

impl Compiler {
    pub(super) fn change_all(&mut self, list: &Expr, wheres: &[Expr], sets: &[(String, Token, Expr)], tok: &Token, pad: &str) -> Result<String, Error> {
        self.check_change(list)?;
        if let Some(code) = self.stored_change_all(list, wheres, sets, tok, pad) {
            return code;
        }
        let (source, item) = self.list_of(list, "`from`")?;
        let (v, fits) = self.fits_all(&item, wheres)?;
        let new = self.new_values(&item, sets)?;
        let signal = self.signal_target(list)?;
        let path = match &signal {
            Some((_, rest, _)) => format!("__s{rest}"),
            None => self.changeable(list)?.0,
        };

        let mut out = format!("{pad}{{ let __fits: Vec<bool> = {source}.iter().map(|{v}| {fits}).collect(); ");
        let mut change = String::new();
        for (at, NewValue { field, ty, code, item, fixed }) in new.iter().enumerate() {
            let field = ident(field);
            if *fixed {
                out.push_str(&new[at].once(at));
                write!(change, "__x.{field} = __new{at}.clone(); ").unwrap();
            } else {
                write!(
                    out,
                    "let __new{at}: Vec<Option<{}>> = {source}.iter().zip(&__fits).map(|({item}, __fit)| if *__fit {{ Some({code}) }} else {{ None }}).collect(); ",
                    ty.rust()
                )
                .unwrap();
                write!(change, "if let Some(__new) = &__new{at}[__at] {{ __x.{field} = __new.clone(); }} ").unwrap();
            }
        }
        let change = if new.is_empty() {
            format!("let mut __at = 0; {path}.retain(|_| {{ __at += 1; !__fits[__at - 1] }});")
        } else {
            format!("for (__at, __x) in {path}.iter_mut().enumerate() {{ if __fits[__at] {{ {change}}} }}")
        };
        // A page only draws again when something changed.
        let change = match signal {
            Some((sig, ..)) => format!("{sig}.update(|__s| {{ {change} }});"),
            None => change,
        };
        writeln!(out, "if __fits.contains(&true) {{ {change} }} }}").unwrap();
        Ok(out)
    }

    /// Every `where` together: the Rust name of an item, and the condition.
    pub(super) fn fits_all(&mut self, item: &Type, wheres: &[Expr]) -> Result<(String, String), Error> {
        let v = self.enter_item(item);
        let all: Result<Vec<String>, Error> = wheres.iter().map(|cond| Ok(format!("({})", self.condition(cond)?))).collect();
        self.leave_item();
        Ok((v, all?.join(" && ")))
    }

    pub(super) fn new_values(&mut self, item: &Type, sets: &[(String, Token, Expr)]) -> Result<Vec<NewValue>, Error> {
        sets.iter().map(|(field, tok, value)| self.new_value(item, field, tok, value)).collect()
    }

    fn new_value(&mut self, item: &Type, field: &str, tok: &Token, value: &Expr) -> Result<NewValue, Error> {
        let at = Expr { kind: ExprKind::Name(field.into()), tok: tok.clone() };
        let ty = self.field_type(item, field, &at)?;
        if let Type::Named(owner, _) = item {
            self.see_field(tok, owner, field, &ty);
        }
        let v = self.enter_item(item);
        let code = self.expect(value, &ty);
        self.leave_item();
        let code = code?;
        let fixed = !code.contains(&v);
        Ok(NewValue { field: field.into(), ty, code, item: v, fixed })
    }
}
