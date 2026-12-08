//! A small JSON reader and writer, so Marteko needs no dependencies.
//!
//! ```
//! use marteko::json::{Json, parse};
//!
//! let value = parse(r#"{"name": "Ada", "age": 36}"#).unwrap();
//! assert_eq!(value.get("name").as_str(), Some("Ada"));
//!
//! let out = Json::object([("ok", Json::from(true))]);
//! assert_eq!(out.to_string(), r#"{"ok":true}"#);
//! ```

use std::fmt::{self, Write};

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    /// Keys keep their order.
    Object(Vec<(String, Json)>),
}

static NULL: Json = Json::Null;

impl Json {
    pub fn object<K: Into<String>>(fields: impl IntoIterator<Item = (K, Json)>) -> Json {
        Json::Object(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    /// A field of an object, or `Null` if it is missing.
    pub fn get(&self, key: &str) -> &Json {
        match self {
            Json::Object(fields) => fields
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v)
                .unwrap_or(&NULL),
            _ => &NULL,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        self.as_f64()
            .filter(|n| *n >= 0.0 && n.fract() == 0.0)
            .map(|n| n as u64)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> &[Json] {
        match self {
            Json::Array(items) => items,
            _ => &[],
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }
}

impl From<bool> for Json {
    fn from(v: bool) -> Json {
        Json::Bool(v)
    }
}
impl From<&str> for Json {
    fn from(v: &str) -> Json {
        Json::String(v.to_string())
    }
}
impl From<String> for Json {
    fn from(v: String) -> Json {
        Json::String(v)
    }
}
impl From<&String> for Json {
    fn from(v: &String) -> Json {
        Json::String(v.clone())
    }
}
macro_rules! from_number {
    ($($t:ty),*) => {$(
        impl From<$t> for Json {
            fn from(v: $t) -> Json { Json::Number(v as f64) }
        }
    )*};
}
from_number!(u16, i32, i64, u32, u64, usize, f32, f64);

impl<T: Into<Json>> From<Vec<T>> for Json {
    fn from(v: Vec<T>) -> Json {
        Json::Array(v.into_iter().map(Into::into).collect())
    }
}

impl Json {
    /// Adds this value to `out`, as JSON text.
    fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Number(n) => write_number(*n, out),
            Json::String(s) => write_string(s, out),
            Json::Array(items) => write_list(items, out, Json::write),
            Json::Object(fields) => {
                out.push('{');
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_string(k, out);
                    out.push(':');
                    v.write(out);
                }
                out.push('}');
            }
        }
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = String::new();
        self.write(&mut out);
        f.write_str(&out)
    }
}

fn write_list<T>(items: &[T], out: &mut String, write: impl Fn(&T, &mut String)) {
    out.push('[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write(item, out);
    }
    out.push(']');
}

fn write_number(n: f64, out: &mut String) {
    // Writing to a String never fails.
    let _ = if n.fract() == 0.0 && n.abs() < 9.0e15 {
        write!(out, "{}", n as i64)
    } else if n.is_finite() {
        write!(out, "{n}")
    } else {
        out.write_str("null")
    };
}

fn write_string(s: &str, out: &mut String) {
    out.push('"');
    // Most text needs nothing special: copy it in pieces as long as possible.
    let mut done = 0;
    for (i, b) in s.bytes().enumerate() {
        // `<` is escaped so JSON can be placed inside a <script> tag safely.
        if b >= 0x20 && !matches!(b, b'"' | b'\\' | b'<') {
            continue;
        }
        out.push_str(&s[done..i]);
        done = i + 1;
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            _ => {
                let _ = write!(out, "\\u{b:04x}");
            }
        }
    }
    out.push_str(&s[done..]);
    out.push('"');
}

/// A type that converts to and from JSON. Implement it once for your own
/// structs; then `net::load`, `net::get_json` and `net::post` work with them.
///
/// ```
/// use marteko::json::{Json, JsonValue};
///
/// struct Point { x: f64, y: f64 }
///
/// impl JsonValue for Point {
///     fn to_json(&self) -> Json {
///         Json::object([("x", Json::from(self.x)), ("y", Json::from(self.y))])
///     }
///     fn from_json(json: &Json) -> Option<Self> {
///         Some(Point { x: json.get("x").as_f64()?, y: json.get("y").as_f64()? })
///     }
/// }
///
/// let p = Point::from_json_str(r#"{"x": 1, "y": 2}"#).unwrap();
/// assert_eq!(p.to_json_string(), r#"{"x":1,"y":2}"#);
/// ```
pub trait JsonValue: Sized {
    fn to_json(&self) -> Json;
    fn from_json(json: &Json) -> Option<Self>;

    /// Adds this value to `out`, as JSON text. Types can do that without
    /// making a [`Json`] first; the text must be the same.
    fn write_json(&self, out: &mut String) {
        self.to_json().write(out);
    }

    fn to_json_string(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }

    fn from_json_str(text: &str) -> Option<Self> {
        Self::from_json(&parse(text).ok()?)
    }
}

/// A list of JSON values is a JSON array.
impl<T: JsonValue> JsonValue for Vec<T> {
    fn to_json(&self) -> Json {
        Json::Array(self.iter().map(JsonValue::to_json).collect())
    }
    fn write_json(&self, out: &mut String) {
        write_list(self, out, T::write_json);
    }
    fn from_json(json: &Json) -> Option<Self> {
        match json {
            Json::Array(items) => items.iter().map(T::from_json).collect(),
            _ => None,
        }
    }
}

impl JsonValue for Json {
    fn to_json(&self) -> Json {
        self.clone()
    }
    fn write_json(&self, out: &mut String) {
        self.write(out);
    }
    fn from_json(json: &Json) -> Option<Self> {
        Some(json.clone())
    }
}

impl JsonValue for i64 {
    fn to_json(&self) -> Json {
        Json::from(*self)
    }
    fn from_json(json: &Json) -> Option<Self> {
        let n = json.as_f64()?;
        (n.fract() == 0.0).then_some(n as i64)
    }
}

impl JsonValue for u64 {
    fn to_json(&self) -> Json {
        Json::from(*self)
    }
    fn from_json(json: &Json) -> Option<Self> {
        json.as_u64()
    }
}

impl JsonValue for f64 {
    fn to_json(&self) -> Json {
        Json::from(*self)
    }
    fn from_json(json: &Json) -> Option<Self> {
        json.as_f64()
    }
}

impl JsonValue for bool {
    fn to_json(&self) -> Json {
        Json::Bool(*self)
    }
    fn from_json(json: &Json) -> Option<Self> {
        json.as_bool()
    }
}

/// An optional value: `null` or a missing field is `None`.
impl<T: JsonValue> JsonValue for Option<T> {
    fn to_json(&self) -> Json {
        match self {
            Some(v) => v.to_json(),
            None => Json::Null,
        }
    }
    fn write_json(&self, out: &mut String) {
        match self {
            Some(v) => v.write_json(out),
            None => out.push_str("null"),
        }
    }
    fn from_json(json: &Json) -> Option<Self> {
        if json.is_null() {
            Some(None)
        } else {
            T::from_json(json).map(Some)
        }
    }
}

impl JsonValue for String {
    fn to_json(&self) -> Json {
        Json::String(self.clone())
    }
    fn write_json(&self, out: &mut String) {
        write_string(self, out);
    }
    fn from_json(json: &Json) -> Option<Self> {
        json.as_str().map(String::from)
    }
}

/// Parses JSON text.
pub fn parse(text: &str) -> Result<Json, String> {
    let mut p = Parser {
        s: text.as_bytes(),
        pos: 0,
        depth: 0,
    };
    let value = p.value()?;
    p.ws();
    if p.pos != p.s.len() {
        return Err(p.err("unexpected text after the value"));
    }
    Ok(value)
}

struct Parser<'a> {
    s: &'a [u8],
    pos: usize,
    /// How many lists and objects we are inside.
    depth: usize,
}

/// Deeper JSON is refused: reading it would use up the stack.
const MAX_DEPTH: usize = 128;

impl Parser<'_> {
    fn err(&self, msg: &str) -> String {
        format!("JSON error at byte {}: {msg}", self.pos)
    }

    fn ws(&mut self) {
        while self.pos < self.s.len() && matches!(self.s[self.pos], b' ' | b'\n' | b'\r' | b'\t') {
            self.pos += 1;
        }
    }

    fn eat(&mut self, b: u8) -> Result<(), String> {
        self.ws();
        if self.s.get(self.pos) == Some(&b) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.err(&format!("expected '{}'", b as char)))
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, String> {
        if self.s[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err(self.err("unknown word"))
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        if self.depth == MAX_DEPTH {
            return Err(self.err("too many lists and objects inside each other"));
        }
        self.depth += 1;
        let value = self.value_inside();
        self.depth -= 1;
        value
    }

    fn value_inside(&mut self) -> Result<Json, String> {
        self.ws();
        match self.s.get(self.pos) {
            None => Err(self.err("unexpected end")),
            Some(b'n') => self.literal("null", Json::Null),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'"') => Ok(Json::String(self.string()?)),
            Some(b'[') => {
                self.pos += 1;
                let mut items = Vec::new();
                self.ws();
                if self.s.get(self.pos) == Some(&b']') {
                    self.pos += 1;
                    return Ok(Json::Array(items));
                }
                loop {
                    items.push(self.value()?);
                    self.ws();
                    match self.s.get(self.pos) {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(Json::Array(items));
                        }
                        _ => return Err(self.err("expected ',' or ']'")),
                    }
                }
            }
            Some(b'{') => {
                self.pos += 1;
                let mut fields = Vec::new();
                self.ws();
                if self.s.get(self.pos) == Some(&b'}') {
                    self.pos += 1;
                    return Ok(Json::Object(fields));
                }
                loop {
                    self.ws();
                    let key = self.string()?;
                    self.eat(b':')?;
                    fields.push((key, self.value()?));
                    self.ws();
                    match self.s.get(self.pos) {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(Json::Object(fields));
                        }
                        _ => return Err(self.err("expected ',' or '}'")),
                    }
                }
            }
            Some(_) => self.number(),
        }
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        while self.pos < self.s.len()
            && matches!(
                self.s[self.pos],
                b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
            )
        {
            self.pos += 1;
        }
        let text = std::str::from_utf8(&self.s[start..self.pos]).unwrap_or("");
        match text.parse::<f64>() {
            Ok(n) if n.is_finite() => Ok(Json::Number(n)),
            _ => Err(self.err("invalid number")),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        if self.s.get(self.pos) != Some(&b'"') {
            return Err(self.err("expected a string"));
        }
        self.pos += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let Some(&b) = self.s.get(self.pos) else {
                return Err(self.err("unterminated string"));
            };
            self.pos += 1;
            match b {
                b'"' => break,
                b'\\' => {
                    let Some(&e) = self.s.get(self.pos) else {
                        return Err(self.err("bad escape"));
                    };
                    self.pos += 1;
                    match e {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let mut code = self.hex4()?;
                            // Surrogate pair (emoji and other characters outside the BMP).
                            if (0xD800..0xDC00).contains(&code)
                                && self.s[self.pos..].starts_with(b"\\u")
                            {
                                self.pos += 2;
                                let low = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&low) {
                                    return Err(self.err("bad \\u escape"));
                                }
                                code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                            }
                            let c = char::from_u32(code).unwrap_or('\u{FFFD}');
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                        }
                        _ => return Err(self.err("bad escape")),
                    }
                }
                b => out.push(b),
            }
        }
        String::from_utf8(out).map_err(|_| self.err("invalid UTF-8"))
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self
            .s
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| self.err("bad \\u escape"))?;
        let text = std::str::from_utf8(digits).map_err(|_| self.err("bad \\u escape"))?;
        self.pos += 4;
        u32::from_str_radix(text, 16).map_err(|_| self.err("bad \\u escape"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let text = r#"{"a":[1,2.5,"x\ny",true,null],"b":{"c":"é 🚀"}}"#;
        let value = parse(text).unwrap();
        assert_eq!(parse(&value.to_string()).unwrap(), value);
        assert_eq!(value.get("b").get("c").as_str(), Some("é 🚀"));
    }

    #[test]
    fn escapes_and_unicode() {
        let value = parse(r#""\u00e9\ud83d\ude80\"""#).unwrap();
        assert_eq!(value.as_str(), Some("é🚀\""));
        assert_eq!(Json::from("</script>").to_string(), "\"\\u003c/script>\"");
    }

    #[test]
    fn writing_without_a_tree() {
        fn same<T: JsonValue>(value: T, text: &str) {
            assert_eq!(value.to_json_string(), text);
            assert_eq!(value.to_json().to_string(), text);
        }
        let text = "a\"b\\c\n\r\t\u{1}<é🚀".to_string();
        same(text, "\"a\\\"b\\\\c\\n\\r\\t\\u0001\\u003cé🚀\"");
        same(String::new(), r#""""#);
        same(vec![Some(1i64), None, Some(-5)], "[1,null,-5]");
        same(Vec::<bool>::new(), "[]");
        same(vec![0.1, -0.0, 1e300 * 1e10, f64::NAN, 3.0], "[0.1,0,null,null,3]");
        same(u64::MAX, "18446744073709552000");
    }

    #[test]
    fn errors() {
        assert!(parse("{").is_err());
        assert!(parse("[1,]").is_err());
        assert!(parse("1 2").is_err());
    }
}
