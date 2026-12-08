//! Logging in without sending the password (SCRAM: RFC 5802 and 7677). Postgres and MongoDB
//! both do it this way.

use aws_lc_rs::{digest, hmac, pbkdf2};

use crate::login;
use crate::wire::base64;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Hash {
    /// For older MongoDB servers, and for Atlas.
    #[cfg(feature = "mongodb")]
    Sha1,
    Sha256,
}

impl Hash {
    fn parts(self) -> (pbkdf2::Algorithm, hmac::Algorithm, &'static digest::Algorithm) {
        match self {
            #[cfg(feature = "mongodb")]
            Hash::Sha1 => (pbkdf2::PBKDF2_HMAC_SHA1, hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &digest::SHA1_FOR_LEGACY_USE_ONLY),
            Hash::Sha256 => (pbkdf2::PBKDF2_HMAC_SHA256, hmac::HMAC_SHA256, &digest::SHA256),
        }
    }
}

pub(crate) struct Scram {
    hash: Hash,
    name: String,
    ours: String,
    /// What the server has to say at the end.
    expected: Vec<u8>,
    pub right: bool,
}

/// More work than this is not a password check any more.
const MAX_ROUNDS: u32 = 10_000_000;

impl Scram {
    /// Postgres knows our name already, so it is empty there.
    pub fn new(hash: Hash, name: &str) -> Scram {
        let name = name.replace('=', "=3D").replace(',', "=2C");
        Scram { hash, name, ours: base64(&login::random::<18>()), expected: Vec::new(), right: false }
    }

    pub fn first(&self) -> String {
        format!("n,,n={},r={}", self.name, self.ours)
    }

    pub fn second(&mut self, password: &str, challenge: &[u8]) -> Option<String> {
        let challenge = std::str::from_utf8(challenge).ok()?;
        let part = |name: &str| challenge.split(',').find_map(|p| p.strip_prefix(name));
        let (both, salt) = (part("r=")?, from_base64(part("s=")?)?);
        let rounds = part("i=")?.parse().ok().filter(|n| *n <= MAX_ROUNDS).and_then(std::num::NonZeroU32::new)?;
        if !both.starts_with(&self.ours) || both.len() == self.ours.len() {
            return None;
        }
        let (slow, quick, plain) = self.hash.parts();
        let mut salted = vec![0; plain.output_len];
        pbkdf2::derive(slow, rounds, &salt, password.as_bytes(), &mut salted);
        let sign = |key: &[u8], what: &[u8]| hmac::sign(&hmac::Key::new(quick, key), what);
        let key = sign(&salted, b"Client Key");
        let stored = digest::digest(plain, key.as_ref());
        let end = format!("c=biws,r={both}");
        let all = format!("n={},r={},{challenge},{end}", self.name, self.ours);
        let signature = sign(stored.as_ref(), all.as_bytes());
        let proof: Vec<u8> = key.as_ref().iter().zip(signature.as_ref()).map(|(a, b)| a ^ b).collect();
        self.expected = sign(sign(&salted, b"Server Key").as_ref(), all.as_bytes()).as_ref().to_vec();
        Some(format!("{end},p={}", base64(&proof)))
    }

    /// Someone who does not know the password cannot say this.
    pub fn check(&mut self, last: &[u8]) -> bool {
        let given = std::str::from_utf8(last).ok().and_then(|l| l.strip_prefix("v=")).and_then(from_base64);
        self.right = !self.expected.is_empty() && given.as_ref() == Some(&self.expected);
        self.right
    }
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut bits, mut size) = (0u32, 0);
    for b in text.trim_end_matches('=').bytes() {
        let value = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        size += 6;
        if size >= 8 {
            size -= 8;
            out.push((bits >> size) as u8);
            bits &= (1 << size) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(hash: Hash, name: &str, ours: &str) -> Scram {
        Scram { ours: ours.into(), ..Scram::new(hash, name) }
    }

    #[test]
    fn logs_in_without_the_password() {
        // The example of RFC 7677.
        let mut scram = with(Hash::Sha256, "user", "rOprNGfwEbeRWgbNEkqO");
        let challenge = "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";

        let answer = scram.second("pencil", challenge.as_bytes()).unwrap();

        assert_eq!(answer, "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=");
        assert!(!scram.check(b"v=7rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4="));
        assert!(scram.check(b"v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4="));
        assert!(scram.second("pencil", b"r=other,s=W22Z,i=4096").is_none());
        assert_eq!(with(Hash::Sha256, "a=b,c", "x").first(), "n,,n=a=3Db=2Cc,r=x");
    }

    #[cfg(feature = "mongodb")]
    #[test]
    fn the_older_way() {
        // The example of RFC 5802.
        let mut scram = with(Hash::Sha1, "user", "fyko+d2lbbFgONRv9qkxdawL");
        let challenge = b"r=fyko+d2lbbFgONRv9qkxdawL3rfcNHYJY1ZVvWVs7j,s=QSXCR+Q6sek8bf92,i=4096";

        let answer = scram.second("pencil", challenge).unwrap();

        assert!(answer.ends_with("p=v0X8v3Bz2T0CJGbJQyF0X+HI4Ts="), "{answer}");
        assert!(scram.check(b"v=rmF9pqV8S7suAoZWja4dJRkFsKQ="));
    }

    #[test]
    fn bytes_as_text() {
        for bytes in [&b""[..], b"a", b"ab", b"abc", &[0, 255, 7, 9]] {
            assert_eq!(from_base64(&base64(bytes)).unwrap(), bytes);
        }
        assert_eq!(from_base64("a*"), None);
    }
}
