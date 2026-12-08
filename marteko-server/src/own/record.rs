//! How a Marteko database writes its changes. A record is what one unit changed: all of it is
//! there, or it does not count.

use std::sync::Arc;

use super::state::{Cell, Change, Field, Item, Login, Shape};
use crate::question::ColumnKind;

/// The length of what follows, and a number that shows whether it is whole.
const HEAD: usize = 8;
/// What is in front of every file.
pub(super) const START: &[u8] = b"Marteko data 1\n";

const SHAPES: u8 = 1;
const PUT: u8 = 2;
const REMOVE: u8 = 3;
const USED: u8 = 4;
const LOG_IN: u8 = 5;
const LOG_OUT: u8 = 6;
const CLEAN: u8 = 7;
const MARK: u8 = 8;
const END: u8 = 9;

/// Never change the order: their places are in the files.
const KINDS: [ColumnKind; 7] = [
    ColumnKind::Whole,
    ColumnKind::Decimal,
    ColumnKind::Boolean,
    ColumnKind::Text,
    ColumnKind::Password,
    ColumnKind::List,
    ColumnKind::Type,
];

fn number(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

/// Small numbers below 0 are short too.
fn whole(out: &mut Vec<u8>, n: i64) {
    number(out, ((n << 1) ^ (n >> 63)) as u64);
}

fn text(out: &mut Vec<u8>, text: &str) {
    number(out, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}

/// Writes one record. `None`: it is too large.
pub(super) fn write<'a>(out: &mut Vec<u8>, changes: impl IntoIterator<Item = &'a Change>) -> Option<()> {
    let start = out.len();
    out.extend([0; HEAD]);
    changes.into_iter().for_each(|change| add(out, change));
    let size = u32::try_from(out.len() - start - HEAD).ok()?;
    let check = check(&out[start + HEAD..]);
    out[start..start + 4].copy_from_slice(&size.to_le_bytes());
    out[start + 4..start + HEAD].copy_from_slice(&check.to_le_bytes());
    Some(())
}

fn add(out: &mut Vec<u8>, change: &Change) {
    match change {
        Change::Shapes(shapes) => {
            out.push(SHAPES);
            number(out, shapes.len() as u64);
            for shape in shapes {
                text(out, &shape.name);
                number(out, shape.fields.len() as u64);
                for field in &shape.fields {
                    text(out, &field.name);
                    let kind = KINDS.iter().position(|k| *k == field.kind).expect("all of them are there");
                    out.extend([kind as u8, u8::from(field.optional) | u8::from(field.gone) << 1]);
                }
            }
        }
        Change::Put(list, item) => {
            out.push(PUT);
            number(out, *list as u64);
            whole(out, item.id);
            number(out, item.cells.len() as u64);
            for cell in &item.cells {
                match cell {
                    Cell::Null => out.push(0),
                    Cell::Boolean(b) => out.push(1 + u8::from(*b)),
                    Cell::Whole(n) => {
                        out.push(3);
                        whole(out, *n);
                    }
                    Cell::Real(n) => {
                        out.push(4);
                        out.extend(n.to_le_bytes());
                    }
                    Cell::Text(t) => {
                        out.push(5);
                        text(out, t);
                    }
                }
            }
        }
        Change::Remove(list, id) | Change::Used(list, id) => {
            out.push(if matches!(change, Change::Used(..)) { USED } else { REMOVE });
            number(out, *list as u64);
            whole(out, *id);
        }
        Change::LogIn(token, login) => {
            out.push(LOG_IN);
            text(out, token);
            text(out, &login.list);
            whole(out, login.user);
            whole(out, login.until);
        }
        Change::LogOut(token) => {
            out.push(LOG_OUT);
            text(out, token);
        }
        Change::CleanLogins(until) => {
            out.push(CLEAN);
            whole(out, *until);
        }
        Change::Mark(who) => {
            out.push(MARK);
            out.extend_from_slice(who);
        }
        Change::End(next) => {
            out.push(END);
            text(out, next);
        }
    }
}

/// What was written, piece by piece. Every function gives `None` when it is not right.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        let (bytes, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(bytes)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.bytes(1)?[0])
    }

    fn number(&mut self) -> Option<u64> {
        let mut out = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            out |= u64::from(byte & 0x7F) << shift;
            if byte < 0x80 {
                return Some(out);
            }
        }
        None
    }

    /// How many of something follow. Each of them is at least a byte.
    fn count(&mut self) -> Option<usize> {
        usize::try_from(self.number()?).ok().filter(|n| *n <= self.0.len())
    }

    fn whole(&mut self) -> Option<i64> {
        let n = self.number()?;
        Some((n >> 1) as i64 ^ -((n & 1) as i64))
    }

    fn text(&mut self) -> Option<&'a str> {
        let count = self.count()?;
        std::str::from_utf8(self.bytes(count)?).ok()
    }

    fn change(&mut self) -> Option<Change> {
        Some(match self.byte()? {
            SHAPES => {
                let mut shapes = Vec::new();
                for _ in 0..self.count()? {
                    let name = self.text()?.to_string();
                    let mut fields = Vec::new();
                    for _ in 0..self.count()? {
                        let name = self.text()?.to_string();
                        let (kind, how) = (*KINDS.get(usize::from(self.byte()?))?, self.byte()?);
                        fields.push(Field { name, kind, optional: how & 1 != 0, gone: how & 2 != 0 });
                    }
                    shapes.push(Shape { name, fields });
                }
                Change::Shapes(shapes)
            }
            PUT => {
                let (list, id) = (self.number()? as usize, self.whole()?);
                let count = self.count()?;
                let mut cells = Vec::with_capacity(count);
                for _ in 0..count {
                    cells.push(match self.byte()? {
                        0 => Cell::Null,
                        1 => Cell::Boolean(false),
                        2 => Cell::Boolean(true),
                        3 => Cell::Whole(self.whole()?),
                        4 => Cell::Real(f64::from_le_bytes(*self.bytes(8)?.first_chunk()?)),
                        5 => Cell::Text(self.text()?.into()),
                        _ => return None,
                    });
                }
                Change::Put(list, Arc::new(Item { id, cells: cells.into() }))
            }
            REMOVE => Change::Remove(self.number()? as usize, self.whole()?),
            USED => Change::Used(self.number()? as usize, self.whole()?),
            LOG_IN => {
                let (token, list) = (self.text()?.into(), self.text()?.into());
                Change::LogIn(token, Login { list, user: self.whole()?, until: self.whole()? })
            }
            LOG_OUT => Change::LogOut(self.text()?.into()),
            CLEAN => Change::CleanLogins(self.whole()?),
            MARK => Change::Mark(*self.bytes(16)?.first_chunk()?),
            END => Change::End(self.text()?.into()),
            _ => return None,
        })
    }
}

/// The next record in these bytes, without its head. `None`: it is not whole.
fn next(bytes: &[u8]) -> Option<&[u8]> {
    let size = u32::from_le_bytes(*bytes.first_chunk()?) as usize;
    let wanted = u32::from_le_bytes(*bytes.get(4..)?.first_chunk()?);
    let record = bytes.get(HEAD..HEAD.checked_add(size)?)?;
    // Nobody writes an empty one, and a piece of disk that nobody wrote looks like that.
    (size > 0 && check(record) == wanted).then_some(record)
}

/// Gives every change in the records to `on`. Gives how long the whole ones are together.
/// `None`: a whole one means nothing, or `on` says so.
pub(super) fn read_all(bytes: &[u8], mut on: impl FnMut(Change) -> Option<()>) -> Option<usize> {
    let mut at = 0;
    while let Some(record) = next(&bytes[at..]) {
        read(record, &mut on)?;
        at += HEAD + record.len();
    }
    Some(at)
}

fn read(record: &[u8], mut on: impl FnMut(Change) -> Option<()>) -> Option<()> {
    let mut reader = Reader(record);
    while !reader.0.is_empty() {
        on(reader.change()?)?;
    }
    Some(())
}

/// CRC-32C: it sees whether something changed by accident.
fn check(bytes: &[u8]) -> u32 {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("sse4.2") {
        // SAFETY: the processor can do it.
        return unsafe { check_fast(bytes) };
    }
    check_plain(bytes)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.2")]
fn check_fast(bytes: &[u8]) -> u32 {
    use std::arch::x86_64::{_mm_crc32_u8, _mm_crc32_u64};
    let (parts, rest) = bytes.as_chunks::<8>();
    let mut all = u64::from(u32::MAX);
    for part in parts {
        all = _mm_crc32_u64(all, u64::from_le_bytes(*part));
    }
    let mut all = all as u32;
    for byte in rest {
        all = _mm_crc32_u8(all, *byte);
    }
    !all
}

fn check_plain(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut crc = i as u32;
            let mut bit = 0;
            while bit < 8 {
                crc = if crc & 1 != 0 { crc >> 1 ^ 0x82F6_3B78 } else { crc >> 1 };
                bit += 1;
            }
            table[i] = crc;
            i += 1;
        }
        table
    };
    !bytes.iter().fold(u32::MAX, |crc, byte| crc >> 8 ^ TABLE[usize::from(crc as u8 ^ byte)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        let field = |name: &str, kind, optional| Field { name: name.into(), kind, optional, gone: !optional };
        let fields = vec![field("a", ColumnKind::Type, true), field("b", ColumnKind::Text, false)];
        let cells = [Cell::Null, Cell::Whole(i64::MIN), Cell::Whole(-1), Cell::Real(0.1), Cell::Boolean(true), Cell::Text("é🙂\0".into())];
        let all = [
            Change::Shapes(vec![Shape { name: "pens".into(), fields }]),
            Change::Put(300, Arc::new(Item { id: i64::MAX, cells: cells.into() })),
            Change::Remove(0, 5),
            Change::Used(1, 70),
            Change::LogIn("token".into(), Login { list: "users".into(), user: 3, until: 1 << 40 }),
            Change::LogOut("token".into()),
            Change::CleanLogins(9),
            Change::Mark([7; 16]),
            Change::End("2-x".into()),
        ];
        let mut bytes = Vec::new();

        write(&mut bytes, &all).unwrap();

        let mut back = Vec::new();
        read(next(&bytes).unwrap(), |change| {
            back.push(change);
            Some(())
        });
        assert_eq!(back, all);
        // Whatever is missing or wrong, it shows.
        assert!((0..bytes.len()).all(|end| next(&bytes[..end]).is_none()));
        for at in 0..bytes.len() {
            let mut wrong = bytes.clone();
            wrong[at] ^= 4;
            assert!(next(&wrong).is_none(), "{at}");
        }
        assert_eq!(next(&[0; 64]), None);
        // Nothing in it can break the reader.
        for at in HEAD..bytes.len() {
            let mut wrong = bytes.clone();
            wrong[at] = 0xFF;
            read(&wrong[HEAD..], |_| Some(()));
            read(&bytes[HEAD..at], |_| Some(()));
        }
    }

    #[test]
    fn the_check_of_the_standard() {
        assert_eq!((check(b"123456789"), check_plain(b"123456789")), (0xE306_9283, 0xE306_9283));
    }
}
