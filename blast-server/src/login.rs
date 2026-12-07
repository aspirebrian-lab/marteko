//! `log in user`, `log out`, `needs: User user` and the type `Password`.
//!
//! A visitor who logs in gets a long random token in a cookie. The database keeps
//! only a hash of it, with the id of the user and how long it is good. So whoever
//! reads the database cannot log in with what is in it, and whoever is removed from
//! the list of users is out at once.
//!
//! The same goes for passwords: PBKDF2 with SHA-512 turns each into something that
//! cannot be turned back, slowly on purpose.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};

#[cfg(any(windows, feature = "database"))]
use crate::database::{Database, Stored};
use crate::http::Request;
#[cfg(any(windows, feature = "database"))]
use crate::{Problem, sqlite::Value};

/// A password that was made unreadable.
#[derive(Clone, PartialEq)]
pub struct Password(pub(crate) String);

/// What OWASP advises for PBKDF2 with SHA-512.
static ROUNDS: AtomicU32 = AtomicU32::new(210_000);

/// For tests: a password that is quick to check is also quick to guess.
pub fn quick_passwords() {
    ROUNDS.store(1, Ordering::Relaxed);
}

impl Password {
    pub fn new(text: &str) -> Password {
        let rounds = ROUNDS.load(Ordering::Relaxed);
        let salt = hex(&random::<16>());
        let hash = hex(&pbkdf2(text.as_bytes(), salt.as_bytes(), rounds));
        Password(format!("pbkdf2-sha512${rounds}${salt}${hash}"))
    }

    /// Is this the password? Takes as long for a wrong one.
    pub fn fits(&self, text: &str) -> bool {
        let parts: Vec<&str> = self.0.split('$').collect();
        let ["pbkdf2-sha512", rounds, salt, hash] = parts[..] else {
            return false;
        };
        let Ok(rounds) = rounds.parse() else {
            return false;
        };
        let given = hex(&pbkdf2(text.as_bytes(), salt.as_bytes(), rounds));
        let different = given.bytes().zip(hash.bytes()).fold(0, |all, (a, b)| all | (a ^ b));
        given.len() == hash.len() && different == 0
    }
}

/// Also the hash stays out of what is printed.
impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a Password")
    }
}

// ----------------------------------------------------------------------
// Who is it?
// ----------------------------------------------------------------------

/// How long someone stays logged in: 30 days.
const STAYS: i64 = 30 * 24 * 60 * 60;

/// What `log in` and `log out` want. It happens after the answer worked.
#[cfg(any(windows, feature = "database"))]
pub(crate) struct Wish {
    db: Database,
    /// The list, and the id in it. `None`: log out.
    user: Option<(&'static str, u64)>,
}

#[cfg(not(any(windows, feature = "database")))]
pub(crate) enum Wish {}

thread_local! {
    /// A request stays on one thread, or one fiber.
    static WISH: RefCell<Option<Wish>> = const { RefCell::new(None) };
}

/// For `fibers.rs` and `together.rs`: this thread goes on with something else.
pub(crate) fn swap(wish: Option<Wish>) -> Option<Wish> {
    WISH.replace(wish)
}

/// A new request: what one before it wanted, and did not get, is gone.
pub(crate) fn forget() {
    WISH.take();
}

/// The name of the cookie. Two servers on one computer share their cookies, so each
/// has its own.
pub(crate) fn cookie_name(server: &str) -> String {
    format!("{}_login", server.to_ascii_lowercase())
}

/// Does what the answer wanted. Gives the cookie for the browser, if it changes.
#[cfg(any(windows, feature = "database"))]
pub(crate) fn finish(request: &Request, name: &str) -> Option<String> {
    let wish = WISH.take()?;
    let db = &wish.db;
    // A token is never used for two people.
    if let Some(old) = request.cookie(name) {
        db.change("DELETE FROM \"blast:logins\" WHERE \"token\" = ?", &[text(&kept(old))]);
    }
    let (token, age) = match wish.user {
        Some((list, id)) => {
            let token = hex(&random::<32>());
            let now = now();
            db.change("DELETE FROM \"blast:logins\" WHERE \"until\" <= ?", &[Value::Whole(now)]);
            db.change(
                "INSERT INTO \"blast:logins\" (\"token\", \"list\", \"user\", \"until\") VALUES (?, ?, ?, ?)",
                &[text(&kept(&token)), text(list), Value::Whole(id as i64), Value::Whole(now + STAYS)],
            );
            (token, STAYS)
        }
        None => (String::new(), 0),
    };
    // No script can read it, and another website cannot make a browser post with it.
    let secure = if request.https { "; Secure" } else { "" };
    Some(format!("{name}={token}; Path=/; Max-Age={age}; HttpOnly; SameSite=Lax{secure}"))
}

#[cfg(not(any(windows, feature = "database")))]
pub(crate) fn finish(_: &Request, _: &str) -> Option<String> {
    WISH.take().map(|wish| match wish {})
}

#[cfg(any(windows, feature = "database"))]
mod with_database {
    use super::*;

    pub(crate) const TABLE: [&str; 2] = [
        "CREATE TABLE IF NOT EXISTS \"blast:logins\" (\"token\" TEXT PRIMARY KEY, \"list\" TEXT NOT NULL, \"user\" INTEGER NOT NULL, \"until\" INTEGER NOT NULL) WITHOUT ROWID",
        "CREATE INDEX IF NOT EXISTS \"blast:logins:until\" ON \"blast:logins\" (\"until\")",
    ];

    /// `log in user`
    pub fn log_in(db: &Database, list: &'static str, id: u64) {
        assert!(id != 0, "`log in` got someone who is not in `{list}`: `add` comes first");
        WISH.set(Some(Wish { db: db.clone(), user: Some((list, id)) }));
    }

    /// `log out`
    pub fn log_out(db: &Database) {
        WISH.set(Some(Wish { db: db.clone(), user: None }));
    }

    /// `needs: User user`. The question is: whose token is this, and is it still good?
    pub fn visitor<T: Stored>(
        db: &Database,
        sql: &'static str,
        token: Option<&str>,
    ) -> Result<T, Problem> {
        token
            .and_then(|token| db.find(sql, &[text(&kept(token)), Value::Whole(now())]))
            .ok_or_else(|| Problem::new(401, "log in first"))
    }

    pub(super) fn text(text: &str) -> Value<'_> {
        Value::Text(text.into())
    }

    /// What the database keeps of a token.
    pub(super) fn kept(token: &str) -> String {
        hex(&sha512(token.as_bytes())[..32])
    }

    pub(super) fn now() -> i64 {
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        since.map_or(0, |t| t.as_secs() as i64)
    }
}
#[cfg(any(windows, feature = "database"))]
pub use with_database::{log_in, log_out, visitor};
#[cfg(any(windows, feature = "database"))]
pub(crate) use with_database::TABLE;
#[cfg(any(windows, feature = "database"))]
use with_database::{kept, now, text};

// ----------------------------------------------------------------------
// Secrets
// ----------------------------------------------------------------------

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Bytes that nobody can guess.
#[cfg(windows)]
fn random<const N: usize>() -> [u8; N] {
    #[link(name = "bcryptprimitives", kind = "raw-dylib")]
    unsafe extern "system" {
        fn ProcessPrng(data: *mut u8, length: usize) -> i32;
    }
    let mut out = [0; N];
    // SAFETY: `out` has room for `N` bytes.
    let good = unsafe { ProcessPrng(out.as_mut_ptr(), N) };
    assert!(good != 0, "Windows gives no random bytes");
    out
}

#[cfg(not(windows))]
fn random<const N: usize>() -> [u8; N] {
    use std::io::Read;
    let mut out = [0; N];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut out))
        .expect("the system gives no random bytes");
    out
}

/// PBKDF2 (RFC 8018) with HMAC-SHA-512: the first 32 bytes.
fn pbkdf2(password: &[u8], salt: &[u8], rounds: u32) -> [u8; 32] {
    let mut key = [0; 128];
    if password.len() > key.len() {
        key[..64].copy_from_slice(&sha512(password));
    } else {
        key[..password.len()].copy_from_slice(password);
    }
    // Both halves of HMAC start with a block that is the same every round.
    let begin = |with: u8| {
        let mut state = START;
        mix(&mut state, &key.map(|b| b ^ with));
        state
    };
    let (inner, outer) = (begin(0x36), begin(0x5c));
    let hmac = |message: &[u8]| hash(outer, 128, &hash(inner, 128, message));
    let mut last = hmac(&[salt, &1u32.to_be_bytes()].concat());
    let mut out = last;
    for _ in 1..rounds {
        last = hmac(&last);
        out.iter_mut().zip(last).for_each(|(o, l)| *o ^= l);
    }
    out[..32].try_into().expect("64 is more than 32")
}

pub(crate) fn sha512(message: &[u8]) -> [u8; 64] {
    hash(START, 0, message)
}

/// Goes on with a hash that has had `before` bytes already.
fn hash(mut state: [u64; 8], before: usize, message: &[u8]) -> [u8; 64] {
    let (blocks, rest) = message.as_chunks();
    blocks.iter().for_each(|block| mix(&mut state, block));
    // The last piece, and the length of everything.
    let length = before + message.len();
    let mut block = [0; 128];
    block[..rest.len()].copy_from_slice(rest);
    block[rest.len()] = 0x80;
    if rest.len() >= 112 {
        mix(&mut state, &block);
        block = [0; 128];
    }
    block[112..].copy_from_slice(&(length as u128 * 8).to_be_bytes());
    mix(&mut state, &block);
    let mut out = [0; 64];
    for (bytes, word) in out.as_chunks_mut().0.iter_mut().zip(state) {
        *bytes = word.to_be_bytes();
    }
    out
}

/// One block of SHA-512 (FIPS 180-4).
fn mix(state: &mut [u64; 8], block: &[u8; 128]) {
    let mut w = [0u64; 80];
    for (word, bytes) in w.iter_mut().zip(block.as_chunks().0) {
        *word = u64::from_be_bytes(*bytes);
    }
    for i in 16..80 {
        let (x, y) = (w[i - 15], w[i - 2]);
        let s0 = x.rotate_right(1) ^ x.rotate_right(8) ^ (x >> 7);
        let s1 = y.rotate_right(19) ^ y.rotate_right(61) ^ (y >> 6);
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for (k, w) in K.iter().zip(w) {
        let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
        let one = h
            .wrapping_add(s1)
            .wrapping_add((e & f) ^ (!e & g))
            .wrapping_add(*k)
            .wrapping_add(w);
        let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
        let two = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
        (h, g, f, e) = (g, f, e, d.wrapping_add(one));
        (d, c, b, a) = (c, b, a, one.wrapping_add(two));
    }
    for (s, new) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *s = s.wrapping_add(new);
    }
}

const START: [u64; 8] = [
    0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1,
    0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
];

const K: [u64; 80] = [
    0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc,
    0x3956c25bf348b538, 0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118,
    0xd807aa98a3030242, 0x12835b0145706fbe, 0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235, 0xc19bf174cf692694,
    0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
    0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5,
    0x983e5152ee66dfab, 0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2, 0xd5a79147930aa725, 0x06ca6351e003826f, 0x142929670a0e6e70,
    0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed, 0x53380d139d95b3df,
    0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
    0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30,
    0xd192e819d6ef5218, 0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8, 0x1e376c085141ab53, 0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373, 0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
    0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b,
    0xca273eceea26619c, 0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178,
    0x06f067aa72176fba, 0x0a637dc5a2c898a6, 0x113f9804bef90dae, 0x1b710b35131c471b,
    0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc, 0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The same from Windows itself.
    #[cfg(windows)]
    fn by_windows(password: &[u8], salt: &[u8], rounds: u32) -> [u8; 32] {
        use std::ffi::c_void;
        #[link(name = "bcrypt", kind = "raw-dylib")]
        unsafe extern "system" {
            fn BCryptDeriveKeyPBKDF2(
                prf: *mut c_void, password: *const u8, password_length: u32, salt: *const u8,
                salt_length: u32, rounds: u64, key: *mut u8, key_length: u32, flags: u32,
            ) -> i32;
        }
        // BCRYPT_HMAC_SHA512_ALG_HANDLE
        let sha512 = 0xd1 as *mut c_void;
        let mut out = [0; 32];
        // SAFETY: every pointer comes with its own length.
        let code = unsafe {
            BCryptDeriveKeyPBKDF2(
                sha512, password.as_ptr(), password.len() as u32, salt.as_ptr(), salt.len() as u32,
                rounds.into(), out.as_mut_ptr(), 32, 0,
            )
        };
        assert_eq!(code, 0);
        out
    }

    #[test]
    fn hashes_like_everyone_else() {
        assert!(hex(&sha512(b"")).starts_with("cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce"));
        assert!(hex(&sha512(b"abc")).starts_with("ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a"));
        assert!(hex(&pbkdf2(b"password", b"salt", 1)).starts_with("867f70cf1ade02cff3752599a3a53dc4af34c7a669815ae5d513554e1c8cf252"));
        #[cfg(windows)]
        for length in (0..300).step_by(7).chain([111, 112, 113, 127, 128, 129]) {
            let password: Vec<u8> = (0..length).map(|i| i as u8).collect();
            let salt = vec![7; length];
            assert_eq!(pbkdf2(&password, &salt, 3), by_windows(&password, &salt, 3), "{length}");
        }
    }

    #[test]
    fn only_the_right_password_fits() {
        let one = Password::new("geheim é");
        assert!(one.0.starts_with("pbkdf2-sha512$210000$"));
        assert!(one.fits("geheim é") && !one.fits("geheim") && !one.fits(""));
        assert_eq!(format!("{one:?}"), "a Password");
        // The same password looks different every time.
        assert_ne!(one, Password::new("geheim é"));
        for broken in ["", "$$$", "pbkdf2-sha512$1$a$", "pbkdf2-sha512$x$a$b", "geheim"] {
            assert!(!Password(broken.into()).fits("") && !Password(broken.into()).fits("geheim"));
        }
        assert_ne!(random::<32>(), random::<32>());
    }
}
