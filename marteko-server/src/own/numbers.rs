//! A number for what is in some fields, to find it in an index. The same database always gives
//! the same number, and nobody outside can guess it. So nobody can make many things that all
//! have the same one.
//!
//! It is SipHash-1-3, as in the maps of Rust. Those can change in a next version, and what is
//! on the disk cannot.

use std::hash::{BuildHasher, RandomState};

/// The secret of a database.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Numbers(pub [u64; 2]);

impl Default for Numbers {
    fn default() -> Numbers {
        Numbers([1, 2].map(|n| RandomState::new().hash_one(n)))
    }
}

pub(super) struct Adder {
    v: [u64; 4],
    tail: u64,
    len: u64,
}

impl Numbers {
    pub fn start(self) -> Adder {
        let [a, b] = self.0;
        let v = [a ^ 0x736f_6d65_7073_6575, b ^ 0x646f_7261_6e64_6f6d, a ^ 0x6c79_6765_6e65_7261, b ^ 0x7465_6462_7974_6573];
        Adder { v, tail: 0, len: 0 }
    }
}

impl Adder {
    fn round(&mut self) {
        let [a, b, c, d] = &mut self.v;
        *a = a.wrapping_add(*b);
        *c = c.wrapping_add(*d);
        *b = b.rotate_left(13) ^ *a;
        *d = d.rotate_left(16) ^ *c;
        *a = a.rotate_left(32).wrapping_add(*d);
        *c = c.wrapping_add(*b);
        *d = d.rotate_left(21) ^ *a;
        *b = b.rotate_left(17) ^ *c;
        *c = c.rotate_left(32);
    }

    fn word(&mut self, word: u64) {
        self.v[3] ^= word;
        self.round();
        self.v[0] ^= word;
    }

    pub fn add(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.tail |= u64::from(*byte) << (self.len % 8 * 8);
            self.len += 1;
            if self.len.is_multiple_of(8) {
                let word = std::mem::take(&mut self.tail);
                self.word(word);
            }
        }
    }

    pub fn end(mut self) -> u64 {
        self.word(self.tail | self.len << 56);
        self.v[2] ^= 0xFF;
        (0..3).for_each(|_| self.round());
        self.v.iter().fold(0, |all, v| all ^ v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_what_rust_does() {
        // The only public one with a fixed key: both halves are 0.
        use std::hash::{DefaultHasher, Hasher};
        let bytes: Vec<u8> = (0..100).collect();
        for end in 0..bytes.len() {
            let mut rust = DefaultHasher::new();
            rust.write(&bytes[..end]);
            let mut ours = Numbers([0, 0]).start();
            ours.add(&bytes[..end / 2]);
            ours.add(&bytes[end / 2..end]);
            assert_eq!(ours.end(), rust.finish(), "{end}");
        }
    }
}
