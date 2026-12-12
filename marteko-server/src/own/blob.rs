//! Azure Blob Storage: only what `cloud.rs` needs of it.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::lock;
use crate::azure::{Identity, Token};
use crate::client::{Ask, query};
use crate::wire::base64;

/// The first one where one append can have 100 MB.
const VERSION: &str = "2022-11-02";
const RESOURCE: &str = "https://storage.azure.com";
/// How long one question may take.
const PATIENCE: Duration = Duration::from_secs(20);
/// Azure takes no more than this in one append.
pub(super) const MOST: usize = 100 << 20;
/// How much goes there or comes back at once.
pub(super) const PIECE: usize = 8 << 20;

#[cfg(test)]
static LIVE_STATS: LiveStats = LiveStats::new();

#[cfg(test)]
pub(crate) struct LiveStats {
    requests: std::sync::atomic::AtomicU64,
    reads: std::sync::atomic::AtomicU64,
    writes: std::sync::atomic::AtomicU64,
    deletes: std::sync::atomic::AtomicU64,
    request_bytes: std::sync::atomic::AtomicU64,
    response_bytes: std::sync::atomic::AtomicU64,
}

#[cfg(test)]
impl LiveStats {
    const fn new() -> Self {
        Self {
            requests: std::sync::atomic::AtomicU64::new(0),
            reads: std::sync::atomic::AtomicU64::new(0),
            writes: std::sync::atomic::AtomicU64::new(0),
            deletes: std::sync::atomic::AtomicU64::new(0),
            request_bytes: std::sync::atomic::AtomicU64::new(0),
            response_bytes: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub(crate) fn reset(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        self.requests.store(0, Relaxed);
        self.reads.store(0, Relaxed);
        self.writes.store(0, Relaxed);
        self.deletes.store(0, Relaxed);
        self.request_bytes.store(0, Relaxed);
        self.response_bytes.store(0, Relaxed);
    }

    pub(crate) fn snapshot(&self) -> (u64, u64, u64, u64, u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        (
            self.requests.load(Relaxed),
            self.reads.load(Relaxed),
            self.writes.load(Relaxed),
            self.deletes.load(Relaxed),
            self.request_bytes.load(Relaxed),
            self.response_bytes.load(Relaxed),
        )
    }
}

#[cfg(test)]
pub(crate) fn live_stats() -> &'static LiveStats { &LIVE_STATS }

pub(crate) struct Container {
    /// `https://shop.blob.core.windows.net/data`
    address: String,
    /// In front of the name of every blob: `ShopData/`
    folder: String,
    /// The signature that was in the address. Without it, Azure must know who we are.
    key: Option<String>,
    who: Identity,
    token: Mutex<Option<Token>>,
    /// It worked before. So whatever Azure says now, someone can make it work again.
    worked: AtomicBool,
}

/// Why it did not happen.
#[derive(Debug, PartialEq)]
pub(crate) enum No {
    /// It is not as we thought: someone else was first, or is busy with it.
    Other,
    /// It is not there.
    Gone,
    /// Maybe it happened, and maybe it did not. It can work a bit later.
    Busy(String),
    /// Azure does not want it.
    Never(String),
}

impl No {
    pub fn text(self) -> String {
        match self {
            No::Other => "another server is busy with it".into(),
            No::Gone => "a part of the database is not there".into(),
            No::Busy(text) | No::Never(text) => text,
        }
    }
}

type Done<T> = Result<T, No>;

impl Container {
    pub fn new(address: &str, name: &str) -> Result<Container, String> {
        const HOW: &str = "its address is not right: it looks like https://shop.blob.core.windows.net/data";
        let (place, key) = address.trim().split_once('?').unwrap_or((address.trim(), ""));
        let place = place.trim_end_matches('/');
        let (kind, rest) = place.split_once("://").ok_or(HOW)?;
        let host = rest.split(['/', ':']).next().unwrap_or_default();
        // Only a test has it on this computer. Others could read along.
        let home = matches!(host, "localhost" | "127.0.0.1");
        if kind != "https" && !(kind == "http" && home) {
            return Err("its address must start with https://".into());
        }
        // The program that pretends to be Azure has the name of the account in the path.
        let before = if home { 2 } else { 1 };
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() <= before || parts.iter().any(|p| p.is_empty()) {
            return Err(HOW.into());
        }
        let (container, folder) = parts.split_at(before + 1);
        Ok(Container {
            address: format!("{kind}://{}", container.join("/")),
            folder: folder.iter().chain([&name]).filter(|f| !f.is_empty()).map(|f| format!("{f}/")).collect(),
            key: Some(key.to_string()).filter(|k| !k.is_empty()),
            who: Identity::new(),
            token: Mutex::default(),
            worked: AtomicBool::new(false),
        })
    }

    fn token(&self) -> Done<String> {
        let mut token = lock(&self.token);
        if token.as_ref().is_none_or(|t| t.until < Instant::now() + Duration::from_secs(120)) {
            *token = Some(self.who.token(RESOURCE).map_err(No::Busy)?);
        }
        Ok(token.as_ref().expect("just asked").text.clone())
    }

    /// From now on, there is always a next try.
    pub fn worked(&self) {
        self.worked.store(true, Relaxed);
    }

    /// `target` is what comes after the container.
    fn ask(&self, method: &str, target: &str, headers: &[(&str, &str)], body: Option<&[u8]>) -> Done<Vec<u8>> {
        match self.ask_once(method, target, headers, body) {
            Err(No::Never(text)) if self.worked.load(Relaxed) => Err(No::Busy(text)),
            done => done,
        }
    }

    fn ask_once(&self, method: &str, target: &str, headers: &[(&str, &str)], body: Option<&[u8]>) -> Done<Vec<u8>> {
        let mut url = format!("{}{target}", self.address);
        let mut headers = headers.to_vec();
        let login;
        if let Some(key) = &self.key {
            url.push(if target.contains('?') { '&' } else { '?' });
            url.push_str(key);
        } else {
            login = format!("Bearer {}", self.token()?);
            headers.push(("Authorization", &login));
        }
        let date = crate::log::web_date(std::time::SystemTime::now());
        headers.extend([("x-ms-version", VERSION), ("x-ms-date", &date)]);
        let ask = Ask {
            method,
            url: &url,
            headers,
            body: body.map(|b| ("application/octet-stream", b)),
            until: Instant::now() + PATIENCE,
            patience: Duration::from_secs(10),
            redirects: 0,
            most: crate::client::MAX_REPLY,
            far: true,
        };
        // The address can have a key in it, and no `Problem` shows it.
        let came = ask.run().map_err(|e| No::Busy(format!("cannot reach Azure: {e}")))?;
        #[cfg(test)]
        {
            use std::sync::atomic::Ordering::Relaxed;
            LIVE_STATS.requests.fetch_add(1, Relaxed);
            match method {
                "GET" => { LIVE_STATS.reads.fetch_add(1, Relaxed); }
                "PUT" => { LIVE_STATS.writes.fetch_add(1, Relaxed); }
                "DELETE" => { LIVE_STATS.deletes.fetch_add(1, Relaxed); }
                _ => {}
            }
            LIVE_STATS.request_bytes.fetch_add(body.map_or(0, |bytes| bytes.len()) as u64, Relaxed);
            LIVE_STATS.response_bytes.fetch_add(came.body.len() as u64, Relaxed);
        }
        let text = came.text();
        let code = between(&text, "<Code>", "</Code>").next().unwrap_or_default();
        match came.status {
            200..300 => Ok(came.body),
            404 if code == "ContainerNotFound" => Err(No::Never(format!("there is no container {}", self.address))),
            404 => Err(No::Gone),
            // Nothing is there after the place that we asked for.
            416 => Ok(Vec::new()),
            409 if code == "ContainerBeingDeleted" => Err(No::Busy("the container is being removed".into())),
            409 | 412 => Err(No::Other),
            401 | 403 => {
                // Perhaps the next one is good.
                *lock(&self.token) = None;
                Err(No::Never(match self.key {
                    Some(_) => format!("the key in the address is not good, or too old, or may not do everything ({code})"),
                    None => format!("this server may not use {}. Give it the role \"Storage Blob Data Contributor\" there, and see whether the firewall lets it in ({code})", self.address),
                }))
            }
            status @ (408 | 429 | 500..) => Err(No::Busy(format!("Azure is busy: it answers {status} {code}"))),
            status => Err(No::Never(format!("Azure answers {status} {code}"))),
        }
    }

    fn blob(&self, name: &str) -> String {
        format!("/{}{name}", self.folder)
    }

    /// The names of everything that is there. Makes the container when it is not.
    pub fn names(&self) -> Done<Vec<String>> {
        let target = format!("?restype=container&comp=list&prefix={}", query(&self.folder));
        let said = match self.ask("GET", &target, &[], None) {
            Err(No::Never(e)) if e.starts_with("there is no container") => {
                return match self.ask("PUT", "?restype=container", &[], None) {
                    Ok(_) | Err(No::Other) => Ok(Vec::new()),
                    Err(no) => Err(no),
                };
            }
            said => said?,
        };
        let said = String::from_utf8_lossy(&said);
        let names = between(&said, "<Name>", "</Name>").filter_map(|n| n.strip_prefix(&self.folder));
        Ok(names.map(String::from).collect())
    }

    /// Makes an empty log. It is fine when that is there already.
    pub fn make_log(&self, name: &str) -> Done<()> {
        let headers = [("x-ms-blob-type", "AppendBlob"), ("If-None-Match", "*")];
        match self.ask("PUT", &self.blob(name), &headers, None) {
            Ok(_) | Err(No::Other) => Ok(()),
            Err(no) => Err(no),
        }
    }

    /// Adds this to a log, when the end is still at this place.
    pub fn append(&self, name: &str, at: u64, bytes: &[u8], lease: Option<&str>) -> Done<()> {
        let at = at.to_string();
        let mut headers = vec![("x-ms-blob-condition-appendpos", at.as_str())];
        headers.extend(lease.map(|id| ("x-ms-lease-id", id)));
        self.ask("PUT", &format!("{}?comp=appendblock", self.blob(name)), &headers, Some(bytes)).map(drop)
    }

    /// Everything from this place on.
    pub fn read(&self, name: &str, from: u64) -> Done<Vec<u8>> {
        let mut all = Vec::new();
        loop {
            let piece = self.read_piece(name, from + all.len() as u64)?;
            if all.is_empty() && piece.len() < PIECE {
                return Ok(piece);
            }
            all.extend_from_slice(&piece);
            if piece.len() < PIECE {
                return Ok(all);
            }
        }
    }

    /// At most [`PIECE`] from this place on.
    pub fn read_piece(&self, name: &str, at: u64) -> Done<Vec<u8>> {
        let range = format!("bytes={at}-{}", at + PIECE as u64 - 1);
        self.ask("GET", &self.blob(name), &[("x-ms-range", &range)], None)
    }

    /// One piece of something that is large. Nobody sees it until [`Container::finish`].
    /// `writer`: so the pieces of two servers do not get mixed.
    pub fn put_piece(&self, name: &str, writer: &str, number: usize, bytes: &[u8]) -> Done<()> {
        let target = format!("{}?comp=block&blockid={}", self.blob(name), query(piece_id(writer, number)));
        self.ask("PUT", &target, &[], Some(bytes)).map(drop)
    }

    /// `new`: only when there is nothing with this name.
    pub fn finish(&self, name: &str, writer: &str, pieces: usize, new: bool) -> Done<()> {
        let all: String = (0..pieces).map(|n| format!("<Latest>{}</Latest>", piece_id(writer, n))).collect();
        let list = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><BlockList>{all}</BlockList>");
        self.ask("PUT", &format!("{}?comp=blocklist", self.blob(name)), if new { &[("If-None-Match", "*")] } else { &[] }, Some(list.as_bytes())).map(drop)
    }

    pub fn remove(&self, name: &str) -> Done<()> {
        match self.ask("DELETE", &self.blob(name), &[], None) {
            Ok(_) | Err(No::Gone) => Ok(()),
            Err(no) => Err(no),
        }
    }

    /// For so many seconds, nobody else can add something to this log. With the same `id`
    /// it starts again.
    pub fn lease(&self, name: &str, id: &str, seconds: u32) -> Done<()> {
        let seconds = seconds.to_string();
        let headers = [("x-ms-lease-action", "acquire"), ("x-ms-lease-duration", &*seconds), ("x-ms-proposed-lease-id", id)];
        self.ask("PUT", &format!("{}?comp=lease", self.blob(name)), &headers, None).map(drop)
    }

    pub fn release(&self, name: &str, id: &str) -> Done<()> {
        let headers = [("x-ms-lease-action", "release"), ("x-ms-lease-id", id)];
        self.ask("PUT", &format!("{}?comp=lease", self.blob(name)), &headers, None).map(drop)
    }
}

/// All of them must be as long.
fn piece_id(writer: &str, number: usize) -> String {
    base64(format!("{writer}{number:09}").as_bytes())
}

/// Every text between these two.
fn between<'a>(text: &'a str, start: &'a str, end: &'a str) -> impl Iterator<Item = &'a str> {
    text.split(start).skip(1).filter_map(move |part| part.split(end).next())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let read = |address: &str| Container::new(address, "ShopData").map(|c| (c.address, c.folder, c.key));
        let is = |address: &str, folder: &str, key: Option<&str>| Ok((address.to_string(), folder.to_string(), key.map(String::from)));

        let plain = "https://shop.blob.core.windows.net/data";
        assert_eq!(read(plain), is(plain, "ShopData/", None));
        assert_eq!(read(&format!("{plain}/a/b/?sv=1&sig=x%3D")), is(plain, "a/b/ShopData/", Some("sv=1&sig=x%3D")));
        let home = "http://127.0.0.1:10000/devstoreaccount1/data";
        assert_eq!(read(home), is(home, "ShopData/", None));
        for wrong in ["shop", "https://shop.blob.core.windows.net", "http://shop.blob.core.windows.net/data", "https://a//b", "http://127.0.0.1:10000/data"] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }
}
