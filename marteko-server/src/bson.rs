//! BSON: how MongoDB writes a document in bytes.

use marteko::json::Json;

/// What is in a document. [`Doc::end`] makes it whole.
#[derive(Clone, Default)]
pub(crate) struct Doc(pub Vec<u8>);

const REAL: u8 = 0x01;
const TEXT: u8 = 0x02;
const DOC: u8 = 0x03;
const LIST: u8 = 0x04;
const BYTES: u8 = 0x05;
const BOOLEAN: u8 = 0x08;
const NOTHING: u8 = 0x0A;
const WHOLE: u8 = 0x12;

impl Doc {
    pub fn new() -> Doc {
        Doc::default()
    }

    fn name(&mut self, kind: u8, name: &str) -> &mut Vec<u8> {
        // Our names never have a 0 in them, and it would end the name.
        debug_assert!(!name.contains('\0'));
        self.0.push(kind);
        self.0.extend(name.bytes().filter(|b| *b != 0));
        self.0.push(0);
        &mut self.0
    }

    pub fn whole(mut self, name: &str, n: i64) -> Doc {
        self.name(WHOLE, name).extend(n.to_le_bytes());
        self
    }

    /// For the few places where MongoDB wants a short one.
    pub fn short(mut self, name: &str, n: i32) -> Doc {
        self.name(0x10, name).extend(n.to_le_bytes());
        self
    }

    pub fn real(mut self, name: &str, n: f64) -> Doc {
        self.name(REAL, name).extend(n.to_le_bytes());
        self
    }

    pub fn truth(mut self, name: &str, yes: bool) -> Doc {
        self.name(BOOLEAN, name).push(yes.into());
        self
    }

    pub fn nothing(mut self, name: &str) -> Doc {
        self.name(NOTHING, name);
        self
    }

    pub fn text(mut self, name: &str, text: &str) -> Doc {
        let out = self.name(TEXT, name);
        out.extend((text.len() as i32 + 1).to_le_bytes());
        out.extend(text.as_bytes());
        out.push(0);
        self
    }

    /// `kind` 4 is the name of a session, and 0 is anything.
    pub fn bytes(mut self, name: &str, kind: u8, bytes: &[u8]) -> Doc {
        let out = self.name(BYTES, name);
        out.extend((bytes.len() as i32).to_le_bytes());
        out.push(kind);
        out.extend(bytes);
        self
    }

    pub fn doc(mut self, name: &str, doc: Doc) -> Doc {
        doc.end(self.name(DOC, name));
        self
    }

    /// A list of documents.
    pub fn docs(self, name: &str, docs: impl IntoIterator<Item = Doc>) -> Doc {
        self.list(name, docs.into_iter().enumerate().fold(Doc::new(), |all, (i, doc)| all.doc(&i.to_string(), doc)))
    }

    /// A list is a document with numbers as names: "0", "1" and so on.
    pub fn list(mut self, name: &str, items: Doc) -> Doc {
        items.end(self.name(LIST, name));
        self
    }

    pub fn json(self, name: &str, json: &Json) -> Doc {
        match json {
            Json::Null => self.nothing(name),
            Json::Bool(b) => self.truth(name, *b),
            // Whole numbers look whole for whoever opens the database.
            Json::Number(n) if n.fract() == 0.0 && n.abs() <= crate::MAX_WHOLE => self.whole(name, *n as i64),
            Json::Number(n) => self.real(name, *n),
            Json::String(text) => self.text(name, text),
            Json::Array(items) => {
                let items = items.iter().enumerate();
                self.list(name, items.fold(Doc::new(), |all, (i, item)| all.json(&i.to_string(), item)))
            }
            Json::Object(fields) => self.doc(name, fields.iter().fold(Doc::new(), |all, (name, value)| all.json(name, value))),
        }
    }

    pub fn end(&self, out: &mut Vec<u8>) {
        out.extend((self.0.len() as i32 + 5).to_le_bytes());
        out.extend(&self.0);
        out.push(0);
    }
}

/// A value in a document.
#[derive(Clone, Copy)]
pub(crate) struct Cell<'a> {
    kind: u8,
    bytes: &'a [u8],
}

fn size(bytes: &[u8]) -> Option<usize> {
    usize::try_from(i32::from_le_bytes(*bytes.first_chunk()?)).ok()
}

fn name_end(bytes: &[u8]) -> Option<usize> {
    bytes.iter().position(|b| *b == 0)
}

/// Goes over everything in a whole document. `None`: it is not right.
pub(crate) fn each<'a>(doc: &'a [u8], mut on: impl FnMut(&'a str, Cell<'a>)) -> Option<()> {
    let length = size(doc)?;
    let mut rest = doc.get(4..length.checked_sub(1)?)?;
    while let Some((kind, after)) = rest.split_first() {
        let end = name_end(after)?;
        let name = std::str::from_utf8(&after[..end]).ok()?;
        let value = &after[end + 1..];
        let length = match kind {
            0x01 | 0x09 | 0x11 | 0x12 => 8,
            0x02 | 0x0D | 0x0E => size(value)?.checked_add(4)?,
            0x03 | 0x04 | 0x0F => size(value)?,
            0x05 => size(value)?.checked_add(5)?,
            0x06 | 0x0A | 0x7F | 0xFF => 0,
            0x07 => 12,
            0x08 => 1,
            0x0B => {
                let first = name_end(value)? + 1;
                first + name_end(&value[first..])? + 1
            }
            0x10 => 4,
            0x13 => 16,
            _ => return None,
        };
        on(name, Cell { kind: *kind, bytes: value.get(..length)? });
        rest = &value[length..];
    }
    Some(())
}

pub(crate) fn find<'a>(doc: &'a [u8], name: &str) -> Option<Cell<'a>> {
    let mut found = None;
    each(doc, |n, cell| {
        if n == name {
            found.get_or_insert(cell);
        }
    })?;
    found
}

impl<'a> Cell<'a> {
    /// An empty list.
    pub const NO_ITEMS: Cell<'static> = Cell { kind: LIST, bytes: &[5, 0, 0, 0, 0] };

    pub fn of(doc: &'a [u8]) -> Cell<'a> {
        Cell { kind: DOC, bytes: doc }
    }

    pub fn is_null(self) -> bool {
        matches!(self.kind, NOTHING | 0x06)
    }

    /// Another program can have stored another kind of number.
    pub fn whole(self) -> Option<i64> {
        Some(match self.kind {
            WHOLE | 0x09 => i64::from_le_bytes(self.bytes.try_into().ok()?),
            0x10 => i32::from_le_bytes(self.bytes.try_into().ok()?).into(),
            REAL => f64::from_le_bytes(self.bytes.try_into().ok()?) as i64,
            BOOLEAN => self.bytes[0].into(),
            _ => return None,
        })
    }

    pub fn real(self) -> Option<f64> {
        match self.kind {
            REAL => Some(f64::from_le_bytes(self.bytes.try_into().ok()?)),
            _ => self.whole().map(|n| n as f64),
        }
    }

    pub fn text(self) -> Option<&'a str> {
        match self.kind {
            TEXT => std::str::from_utf8(self.bytes.get(4..self.bytes.len().checked_sub(1)?)?).ok(),
            _ => None,
        }
    }

    pub fn bytes(self) -> Option<&'a [u8]> {
        if self.kind == BYTES { self.bytes.get(5..) } else { None }
    }

    /// The document or list in it.
    pub fn doc(self) -> Option<&'a [u8]> {
        matches!(self.kind, DOC | LIST).then_some(self.bytes)
    }

    /// Every document in a list.
    pub fn docs(self) -> Option<Vec<&'a [u8]>> {
        let mut all = Vec::new();
        each(self.doc()?, |_, cell| all.extend(cell.doc()))?;
        Some(all)
    }

    pub fn json(self) -> Json {
        match self.kind {
            BOOLEAN => Json::Bool(self.bytes[0] != 0),
            TEXT => Json::String(self.text().unwrap_or_default().into()),
            LIST => {
                let mut items = Vec::new();
                each(self.bytes, |_, cell| items.push(cell.json()));
                Json::Array(items)
            }
            DOC => {
                let mut fields = Vec::new();
                each(self.bytes, |name, cell| fields.push((name.to_string(), cell.json())));
                Json::Object(fields)
            }
            _ => self.real().map_or(Json::Null, Json::Number),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_there_and_back() {
        let json = marteko::json::parse(r#"{"a":[1,2.5,"é\u0000$x",null,true],"b":{"c":[],"d":-3}}"#).unwrap();
        let mut bytes = Vec::new();
        Doc::new().json("it", &json).whole("n", -5).bytes("raw", 0, &[7, 8]).real("r", 1.5).end(&mut bytes);

        assert_eq!(find(&bytes, "it").unwrap().json().to_string(), json.to_string());
        assert_eq!(find(&bytes, "n").unwrap().whole(), Some(-5));
        assert_eq!(find(&bytes, "raw").unwrap().bytes(), Some(&[7, 8][..]));
        assert_eq!(find(&bytes, "r").unwrap().real(), Some(1.5));
        assert!(find(&bytes, "x").is_none());
        // Whatever is missing, it does not go wrong.
        assert!((0..bytes.len()).all(|end| each(&bytes[..end], |_, _| {}).is_none() || end + 1 == bytes.len()));
    }

    #[test]
    fn the_example_of_the_standard() {
        let mut bytes = Vec::new();
        Doc::new().text("hello", "world").end(&mut bytes);

        assert_eq!(bytes, b"\x16\x00\x00\x00\x02hello\x00\x06\x00\x00\x00world\x00\x00");
    }
}
