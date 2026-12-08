//! The command format shared by Rust, `assets/marteko.js` and the test DOM.
//!
//! A command is an opcode followed by its arguments, all `u32` words.
//! A string argument is two words: its byte offset and byte length in a
//! separate UTF-8 byte buffer. Keep this file and the `OP` table in
//! `assets/marteko.js` in sync.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub(crate) enum Op {
    /// id, tag
    CreateElement = 1,
    /// id, text
    CreateText = 2,
    /// id
    CreateComment = 3,
    /// id, name, value
    SetAttr = 4,
    /// id, name
    RemoveAttr = 5,
    /// id, text
    SetText = 6,
    /// parent, child
    Append = 7,
    /// child, reference
    InsertBefore = 8,
    /// id
    Remove = 9,
    /// id, event, handler
    Listen = 10,
    /// id, name, value
    SetProp = 11,
    /// id, name, on
    SetBool = 12,
    /// id, class, on
    ToggleClass = 13,
    /// id, property, value
    SetStyle = 14,
    /// id, method
    Call = 15,
    /// selector, count, ids...
    Mount = 16,
    /// id, tag
    CreateSvgElement = 17,
    /// name, value
    SetRootAttr = 18,
}

impl Op {
    pub(crate) fn from_u32(value: u32) -> Option<Op> {
        use Op::*;
        Some(match value {
            1 => CreateElement,
            2 => CreateText,
            3 => CreateComment,
            4 => SetAttr,
            5 => RemoveAttr,
            6 => SetText,
            7 => Append,
            8 => InsertBefore,
            9 => Remove,
            10 => Listen,
            11 => SetProp,
            12 => SetBool,
            13 => ToggleClass,
            14 => SetStyle,
            15 => Call,
            16 => Mount,
            17 => CreateSvgElement,
            18 => SetRootAttr,
            _ => return None,
        })
    }
}

#[derive(Default)]
pub(crate) struct Buffer {
    pub(crate) words: Vec<u32>,
    pub(crate) bytes: Vec<u8>,
}

impl Buffer {
    pub(crate) fn word(&mut self, w: u32) {
        self.words.push(w);
    }

    pub(crate) fn str(&mut self, s: &str) {
        self.words.push(self.bytes.len() as u32);
        self.words.push(s.len() as u32);
        self.bytes.extend_from_slice(s.as_bytes());
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
}

/// Reads commands back. Used by the native test DOM.
pub(crate) struct Reader<'a> {
    words: &'a [u32],
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(words: &'a [u32], bytes: &'a [u8]) -> Self {
        Reader {
            words,
            bytes,
            pos: 0,
        }
    }

    pub(crate) fn done(&self) -> bool {
        self.pos >= self.words.len()
    }

    pub(crate) fn word(&mut self) -> u32 {
        let w = self.words[self.pos];
        self.pos += 1;
        w
    }

    pub(crate) fn str(&mut self) -> &'a str {
        let offset = self.word() as usize;
        let len = self.word() as usize;
        std::str::from_utf8(&self.bytes[offset..offset + len])
            .expect("Marteko: invalid UTF-8 in buffer")
    }
}
