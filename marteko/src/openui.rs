//! Render a completed, read-only subset of OpenUI Lang through registered Marteko parts.

use std::collections::BTreeMap;

use crate::json::{self, Json};
use crate::{IntoView, View, el};

const MAX_SOURCE: usize = 128 * 1024;
const MAX_DEPTH: usize = 48;
const MAX_WORK: usize = 256 * 1024;

enum Value<'a> {
    Literal(Json),
    Reference(&'a str),
    Array(Vec<Value<'a>>),
    Object(Vec<(String, Value<'a>)>),
    Component(&'a str, Vec<Value<'a>>),
}

struct Parser<'a>(&'a str);

impl<'a> Parser<'a> {
    fn skip(&mut self, newlines: bool) {
        loop {
            self.0 = self
                .0
                .trim_start_matches(|c| matches!(c, ' ' | '\t' | '\r') || newlines && c == '\n');
            if self.0.starts_with("//") || self.0.starts_with('#') {
                self.0 = self.0.find('\n').map_or("", |end| &self.0[end..]);
            } else {
                break;
            }
        }
    }

    fn eat(&mut self, ch: char) -> bool {
        if let Some(rest) = self.0.strip_prefix(ch) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn name(&mut self) -> Option<&'a str> {
        if !self
            .0
            .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        {
            return None;
        }
        let end = self
            .0
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(self.0.len());
        let (name, rest) = self.0.split_at(end);
        self.0 = rest;
        Some(name)
    }

    fn scalar(&mut self) -> Option<Json> {
        let end = if self.0.starts_with('"') {
            let mut escaped = false;
            let mut close = None;
            for (index, ch) in self.0.char_indices().skip(1) {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    close = Some(index + 1);
                    break;
                }
            }
            close?
        } else {
            self.0
                .find(|c: char| !matches!(c, '0'..='9' | '.' | 'e' | 'E' | '+' | '-'))
                .unwrap_or(self.0.len())
        };
        let (text, rest) = self.0.split_at(end);
        let value = json::parse(text).ok()?;
        if matches!(&value, Json::Number(n) if !n.is_finite()) {
            return None;
        }
        self.0 = rest;
        Some(value)
    }

    fn sequence<T>(
        &mut self,
        end: char,
        mut item: impl FnMut(&mut Self) -> Option<T>,
    ) -> Option<Vec<T>> {
        let mut items = Vec::new();
        loop {
            self.skip(true);
            if self.eat(end) {
                return Some(items);
            }
            items.push(item(self)?);
            self.skip(true);
            self.eat(',');
        }
    }

    fn value(&mut self, depth: usize) -> Option<Value<'a>> {
        if depth == 0 {
            return None;
        }
        if self.eat('[') {
            return Some(Value::Array(self.sequence(']', |p| p.value(depth - 1))?));
        }
        if self.eat('{') {
            let fields = self.sequence('}', |p| {
                let key = if p.0.starts_with('"') {
                    p.scalar()?.as_str()?.to_owned()
                } else {
                    p.name()?.to_owned()
                };
                p.skip(true);
                if !p.eat(':') {
                    return None;
                }
                p.skip(true);
                Some((key, p.value(depth - 1)?))
            })?;
            return Some(Value::Object(fields));
        }
        if self
            .0
            .starts_with(|c: char| c == '"' || c == '-' || c.is_ascii_digit())
        {
            return Some(Value::Literal(self.scalar()?));
        }
        let name = self.name()?;
        self.skip(false);
        if self.eat('(') {
            if !name.starts_with(|c: char| c.is_ascii_uppercase())
                || matches!(name, "Query" | "Mutation" | "Action")
            {
                return None;
            }
            return Some(Value::Component(
                name,
                self.sequence(')', |p| p.value(depth - 1))?,
            ));
        }
        Some(match name {
            "true" => Value::Literal(Json::Bool(true)),
            "false" => Value::Literal(Json::Bool(false)),
            "null" => Value::Literal(Json::Null),
            name => Value::Reference(name),
        })
    }

    fn document(mut self) -> Option<BTreeMap<&'a str, Value<'a>>> {
        let mut bindings = BTreeMap::new();
        loop {
            self.skip(true);
            if self.0.is_empty() {
                return Some(bindings);
            }
            let name = self.name()?;
            self.skip(false);
            if !self.eat('=') {
                return None;
            }
            self.skip(false);
            let value = self.value(MAX_DEPTH)?;
            self.skip(false);
            if (!self.0.is_empty() && !self.eat('\n')) || bindings.insert(name, value).is_some() {
                return None;
            }
        }
    }
}

type RenderPart = Box<dyn FnOnce() -> View>;
type Components<'a> = dyn Fn(&str, &[Json]) -> Option<RenderPart> + 'a;

struct Response<'a> {
    bindings: BTreeMap<&'a str, Value<'a>>,
    component: &'a Components<'a>,
}

fn spend(work: &mut usize, amount: usize) -> Option<()> {
    *work = work.checked_sub(amount)?;
    Some(())
}

impl Response<'_> {
    fn data(&self, value: &Value<'_>, depth: usize, work: &mut usize) -> Option<Json> {
        let next = depth.checked_sub(1)?;
        spend(work, 32)?;
        Some(match value {
            Value::Literal(json) => {
                spend(work, json.as_str().map_or(0, str::len))?;
                json.clone()
            }
            Value::Reference(name) => self.data(self.bindings.get(name)?, next, work)?,
            Value::Array(values) => Json::Array(
                values
                    .iter()
                    .map(|value| self.data(value, next, work))
                    .collect::<Option<_>>()?,
            ),
            Value::Object(fields) => {
                let mut resolved = Vec::with_capacity(fields.len());
                for (key, value) in fields {
                    spend(work, key.len())?;
                    resolved.push((key.clone(), self.data(value, next, work)?));
                }
                Json::Object(resolved)
            }
            Value::Component(..) => return None,
        })
    }

    fn view(&self, value: &Value<'_>, depth: usize, work: &mut usize) -> Option<RenderPart> {
        let next = depth.checked_sub(1)?;
        spend(work, 256)?;
        match value {
            Value::Reference(name) => self.view(self.bindings.get(name)?, next, work),
            Value::Component("Stack", args) => {
                let [children] = args.as_slice() else {
                    return None;
                };
                let children = self.children(children, next, work)?;
                Some(Box::new(move || {
                    el("div")
                        .class("mk-openui-stack")
                        .children(children.into_iter().map(|child| child()))
                        .into_view()
                }))
            }
            Value::Component(name, args) => {
                let args = args
                    .iter()
                    .map(|value| self.data(value, next, work))
                    .collect::<Option<Vec<_>>>()?;
                (self.component)(name, &args)
            }
            _ => None,
        }
    }

    fn children(
        &self,
        value: &Value<'_>,
        depth: usize,
        work: &mut usize,
    ) -> Option<Vec<RenderPart>> {
        let next = depth.checked_sub(1)?;
        match value {
            Value::Reference(name) => self.children(self.bindings.get(name)?, next, work),
            Value::Array(values) => values
                .iter()
                .map(|child| self.view(child, next, work))
                .collect(),
            _ => None,
        }
    }
}

/// Render raw OpenUI Lang with a root assignment. Only registered parts and
/// the built-in layout Stack are rendered. Invalid answers show a fallback.
pub fn render(source: &str, component: impl Fn(&str, &[Json]) -> Option<RenderPart>) -> View {
    if source.trim().is_empty() {
        return View::empty();
    }
    let view = (|| {
        if source.len() > MAX_SOURCE {
            return None;
        }
        let response = Response {
            bindings: Parser(source).document()?,
            component: &component,
        };
        let mut work = MAX_WORK;
        let draw = response.view(response.bindings.get("root")?, MAX_DEPTH, &mut work)?;
        Some(draw())
    })();
    view.unwrap_or_else(|| {
        el("p")
            .child("This OpenUI response could not be displayed.")
            .into_view()
    })
}
