//! Who is it? An app in Azure shows a token from Microsoft Entra. It says who the app is, for
//! whom the token was made and until when, and Entra signed it.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aws_lc_rs::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use marteko::json::{self, Json};

use crate::client::{Ask, MAX_REPLY};

use super::lock;

/// The clocks of two computers are never the same.
const SLACK: f64 = 300.0;
/// The keys of Entra change sometimes.
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);
/// Anyone can send a token with a key that does not exist.
const AGAIN: Duration = Duration::from_secs(60);
/// So many tokens are remembered.
const MOST: usize = 10_000;

pub(super) struct Entra {
    tenant: String,
    /// The app registration of this database.
    app: String,
    /// `https://login.microsoftonline.com`
    address: String,
    keys: Mutex<Keys>,
    /// Tokens that were right, with whose they are and until when.
    known: Mutex<HashMap<String, (String, f64)>>,
}

/// Its two numbers.
#[derive(Clone)]
struct Key {
    n: Vec<u8>,
    e: Vec<u8>,
}

#[derive(Default)]
struct Keys {
    /// By the name of the key.
    all: HashMap<String, Key>,
    asked: Option<Instant>,
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |t| t.as_secs_f64())
}

/// Base64, as it is in a token.
fn bytes(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut bits, mut count) = (Vec::with_capacity(text.len() * 3 / 4), 0u32, 0);
    for b in text.bytes() {
        let six = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(six);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Some(out)
}

fn part(text: &str) -> Option<Json> {
    json::parse(std::str::from_utf8(&bytes(text)?).ok()?).ok()
}

impl Entra {
    pub fn new(tenant: &str, app: &str, address: &str) -> Entra {
        Entra { tenant: tenant.to_ascii_lowercase(), app: app.to_ascii_lowercase(), address: address.into(), keys: Mutex::default(), known: Mutex::default() }
    }

    /// The object id of whoever has this token. `None`: the token is not right.
    pub fn who(&self, token: &str) -> Result<Option<String>, String> {
        let short = super::users::hash(token);
        if let Some((who, until)) = lock(&self.known).get(&short)
            && now() < *until
        {
            return Ok(Some(who.clone()));
        }
        let Some((who, until)) = self.check(token)? else { return Ok(None) };
        let mut known = lock(&self.known);
        if known.len() >= MOST {
            known.clear();
        }
        known.insert(short, (who.clone(), until));
        Ok(Some(who))
    }

    fn check(&self, token: &str) -> Result<Option<(String, f64)>, String> {
        let Some((signed, signature)) = token.rsplit_once('.') else { return Ok(None) };
        let Some((head, claims)) = signed.split_once('.').and_then(|(h, c)| Some((part(h)?, part(c)?))) else { return Ok(None) };
        // Only this way of signing: a token does not choose how we check it.
        let (Some("RS256"), Some(key), Some(signature)) = (head.get("alg").as_str(), head.get("kid").as_str(), bytes(signature)) else {
            return Ok(None);
        };
        let Some(Key { n, e }) = self.key(key)? else { return Ok(None) };
        let key = RsaPublicKeyComponents { n: &n, e: &e };
        if key.verify(&RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &signature).is_err() {
            return Ok(None);
        }
        let claim = |name: &str| claims.get(name).as_str().unwrap_or_default().to_ascii_lowercase();
        let makers = [format!("https://login.microsoftonline.com/{}/v2.0", self.tenant), format!("https://sts.windows.net/{}/", self.tenant)];
        let audience = claim("aud");
        let (Some(until), from) = (claims.get("exp").as_f64(), claims.get("nbf").as_f64().unwrap_or(0.0)) else { return Ok(None) };
        let right = makers.contains(&claim("iss"))
            && claim("tid") == self.tenant
            && audience.strip_prefix("api://").unwrap_or(&audience) == self.app
            && now() < until + SLACK
            && now() > from - SLACK;
        let who = claim("oid");
        Ok((right && !who.is_empty()).then_some((who, until)))
    }

    fn key(&self, name: &str) -> Result<Option<Key>, String> {
        {
            let keys = lock(&self.keys);
            let age = keys.asked.map(|t| t.elapsed());
            let found = keys.all.get(name);
            if age.is_some_and(|age| age < if found.is_some() { KEEP } else { AGAIN }) {
                return Ok(found.cloned());
            }
        }
        // Others can go on with the keys that we have.
        let fresh = self.ask();
        let mut keys = lock(&self.keys);
        keys.asked = Some(Instant::now());
        match fresh {
            Ok(all) => keys.all = all,
            // The old ones are still good.
            Err(_) if keys.all.contains_key(name) => {}
            Err(e) => {
                keys.asked = None;
                return Err(e);
            }
        }
        Ok(keys.all.get(name).cloned())
    }

    fn ask(&self) -> Result<HashMap<String, Key>, String> {
        let url = format!("{}/{}/discovery/v2.0/keys", self.address, self.tenant);
        let wrong = |e: String| format!("Microsoft Entra does not say what its keys are: {e}");
        let ask = Ask { method: "GET", url: &url, headers: Vec::new(), body: None, until: Instant::now() + Duration::from_secs(10), patience: Duration::from_secs(5), redirects: 0, most: MAX_REPLY, far: true };
        let came = ask.run().map_err(|e| wrong(e.to_string()))?;
        if came.status != 200 {
            return Err(wrong(format!("it answers {}", came.status)));
        }
        let found = json::parse(&came.text()).map_err(wrong)?;
        let key = |key: &Json| {
            let text = |name: &str| key.get(name).as_str();
            Some((text("kid")?.to_string(), Key { n: bytes(text("n")?)?, e: bytes(text("e")?)? }))
        };
        Ok(found.get("keys").as_array().iter().filter(|k| k.get("kty").as_str() == Some("RSA")).filter_map(key).collect())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::{KeyPair, RSA_PKCS1_SHA256, RsaKeyPair};

    use super::*;

    const TENANT: &str = "aaaaaaaa-2222-3333-4444-555555555555";
    const APP: &str = "bbbbbbbb-2222-3333-4444-555555555555";

    fn base64(bytes: &[u8]) -> String {
        crate::wire::base64(bytes).replace('+', "-").replace('/', "_").replace('=', "")
    }

    #[test]
    fn only_a_token_that_is_right() {
        let pair = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        let other = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        // Two numbers in a row: the first one has 256 bytes, after a 0.
        let public = pair.public_key().as_ref();
        let (n, e) = (&public[9..9 + 256], &public[public.len() - 3..]);
        let keys = format!(r#"{{"keys":[{{"kty":"RSA","kid":"k1","n":"{}","e":"{}"}}]}}"#, base64(n), base64(e));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 4096]);
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{keys}", keys.len());
            }
        });
        let entra = Entra::new(TENANT, APP, &address);
        let time = now();
        let good = format!(r#"{{"aud":"api://{APP}","iss":"https://sts.windows.net/{TENANT}/","tid":"{TENANT}","oid":"ME","nbf":{},"exp":{}}}"#, time - 10.0, time + 1000.0);
        let token = |pair: &RsaKeyPair, head: &str, claims: &str| {
            let signed = format!("{}.{}", base64(head.as_bytes()), base64(claims.as_bytes()));
            let mut signature = vec![0; pair.public_modulus_len()];
            pair.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), signed.as_bytes(), &mut signature).unwrap();
            format!("{signed}.{}", base64(&signature))
        };
        let head = r#"{"alg":"RS256","kid":"k1"}"#;
        let who = |token: &str| entra.who(token).unwrap();

        let right = token(&pair, head, &good);
        assert_eq!(who(&right).as_deref(), Some("me"));
        assert_eq!(who(&right).as_deref(), Some("me"));
        let newer = good.replace("api://", "").replace(&format!("https://sts.windows.net/{TENANT}/"), &format!("https://login.microsoftonline.com/{TENANT}/v2.0"));
        assert_eq!(who(&token(&pair, head, &newer)).as_deref(), Some("me"));

        assert_eq!(who(&token(&other, head, &good)), None);
        for (from, to) in [(APP, TENANT), ("sts.windows.net", "sts.evil.net"), ("\"oid\":\"ME\"", "\"x\":1"), ("\"exp\"", "\"nothing\""), ("\"tid\":\"a", "\"tid\":\"b")] {
            assert!(good.contains(from));
            assert_eq!(who(&token(&pair, head, &good.replace(from, to))), None, "{from}");
        }
        let old = good.replace(&format!("\"exp\":{}", time + 1000.0), &format!("\"exp\":{}", time - 1000.0));
        assert_eq!(who(&token(&pair, head, &old)), None);
        for head in [r#"{"alg":"none","kid":"k1"}"#, r#"{"alg":"HS256","kid":"k1"}"#, r#"{"alg":"RS256","kid":"k2"}"#, r#"{"alg":"RS256","kid":"k3"}"#] {
            assert_eq!(who(&token(&pair, head, &good)), None);
        }
        let (signed, _) = right.rsplit_once('.').unwrap();
        for wrong in ["", "a", "a.b.c", "..", &format!("{signed}."), signed] {
            assert_eq!(who(wrong), None);
        }
        // A key that does not exist is not asked for every time.
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
