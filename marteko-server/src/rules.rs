//! Rules on the fields of a `type`: `Text text is not empty, is at most 500 letters`.

use marteko::json::Json;

pub enum Rule {
    AtLeast(f64),
    AtMost(f64),
    MoreThan(f64),
    LessThan(f64),
    /// Letters of a Text, or items of a List. `is not empty` is 1.
    MinSize(usize),
    MaxSize(usize),
    Contains(&'static str),
    StartsWith(&'static str),
    EndsWith(&'static str),
}

impl Rule {
    /// What is wrong with a value that has the right type already.
    pub(crate) fn broken(&self, value: &Json) -> Option<String> {
        let (fits, list) = match value {
            Json::Number(n) => (self.fits_number(*n), false),
            Json::String(text) => (self.fits_text(text), false),
            Json::Array(items) => (self.fits_size(items.len()), true),
            _ => (true, false),
        };
        if fits {
            return None;
        }
        Some(match self {
            Rule::MinSize(1) => "is empty".into(),
            Rule::MinSize(_) | Rule::MaxSize(_) => format!("must have {}", self.show(list)),
            Rule::Contains(t) => format!("must contain \"{t}\""),
            Rule::StartsWith(t) => format!("must start with \"{t}\""),
            Rule::EndsWith(t) => format!("must end with \"{t}\""),
            _ => format!("must be {}", self.show(list)),
        })
    }

    fn fits_number(&self, n: f64) -> bool {
        match self {
            Rule::AtLeast(least) => n >= *least,
            Rule::AtMost(most) => n <= *most,
            Rule::MoreThan(low) => n > *low,
            Rule::LessThan(high) => n < *high,
            _ => true,
        }
    }

    fn fits_text(&self, text: &str) -> bool {
        match self {
            Rule::Contains(t) => text.contains(t),
            Rule::StartsWith(t) => text.starts_with(t),
            Rule::EndsWith(t) => text.ends_with(t),
            _ => self.fits_size(text.chars().count()),
        }
    }

    fn fits_size(&self, size: usize) -> bool {
        match self {
            Rule::MinSize(least) => size >= *least,
            Rule::MaxSize(most) => size <= *most,
            _ => true,
        }
    }

    /// "at most 500 letters"
    fn show(&self, list: bool) -> String {
        let size = |n: usize| {
            let unit = if list { "item" } else { "letter" };
            format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
        };
        match self {
            Rule::AtLeast(n) => format!("at least {n}"),
            Rule::AtMost(n) => format!("at most {n}"),
            Rule::MoreThan(n) => format!("more than {n}"),
            Rule::LessThan(n) => format!("less than {n}"),
            Rule::MinSize(1) => "not empty".into(),
            Rule::MinSize(n) => format!("at least {}", size(*n)),
            Rule::MaxSize(n) => format!("at most {}", size(*n)),
            Rule::Contains(t) => format!("contains \"{t}\""),
            Rule::StartsWith(t) => format!("starts with \"{t}\""),
            Rule::EndsWith(t) => format!("ends with \"{t}\""),
        }
    }
}

/// Adds the rules to the JSON Schema of a field. `x-marteko-rules` is for `/docs`.
pub(crate) fn describe(rules: &[Rule], list: bool, fields: &mut Vec<(String, Json)>) {
    if rules.is_empty() {
        return;
    }
    let (min, max) = if list {
        ("minItems", "maxItems")
    } else {
        ("minLength", "maxLength")
    };
    let mut limit = |key: &str, n: f64, stricter: fn(f64, f64) -> f64| {
        match fields.iter_mut().find(|(k, _)| k == key) {
            Some((_, Json::Number(old))) => *old = stricter(*old, n),
            _ => fields.push((key.into(), Json::Number(n))),
        }
    };
    let mut patterns = Vec::new();
    for rule in rules {
        match rule {
            Rule::AtLeast(n) => limit("minimum", *n, f64::max),
            Rule::AtMost(n) => limit("maximum", *n, f64::min),
            Rule::MoreThan(n) => limit("exclusiveMinimum", *n, f64::max),
            Rule::LessThan(n) => limit("exclusiveMaximum", *n, f64::min),
            Rule::MinSize(n) => limit(min, *n as f64, f64::max),
            Rule::MaxSize(n) => limit(max, *n as f64, f64::min),
            Rule::Contains(t) => patterns.push(escaped(t)),
            Rule::StartsWith(t) => patterns.push(format!("^{}", escaped(t))),
            Rule::EndsWith(t) => patterns.push(format!("{}$", escaped(t))),
        }
    }
    if !patterns.is_empty() {
        let all = patterns.into_iter().map(|p| Json::object([("pattern", Json::from(p))]));
        fields.push(("allOf".into(), Json::Array(all.collect())));
    }
    let shown: Vec<String> = rules.iter().map(|r| r.show(list)).collect();
    fields.push(("x-marteko-rules".into(), shown.join(", ").into()));
}

/// A text as a regular expression that means exactly that text.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if "\\^$.*+?()[]{}|/".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
