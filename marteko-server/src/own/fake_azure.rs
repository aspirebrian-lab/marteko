//! Stands in for Azure Blob Storage, as far as `blob.rs` uses it. It follows the same rules,
//! and it can also be as bad as a real network.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::lock;

#[derive(Default)]
pub(crate) struct Blob {
    pub bytes: Vec<u8>,
    /// How many times something was added. `None`: it is not a log.
    pub appends: Option<usize>,
    pieces: BTreeMap<String, Vec<u8>>,
    lease: Option<(String, Instant, u64)>,
}

#[derive(Default)]
pub(crate) struct Azure {
    pub blobs: Mutex<BTreeMap<String, Blob>>,
    container: Mutex<bool>,
    /// How long every answer takes.
    pub slow: AtomicU64,
    /// One of so many questions goes wrong. 0: none.
    pub bad: AtomicUsize,
    count: AtomicUsize,
    pub reads: AtomicUsize,
    pub writes: AtomicUsize,
    pub read_bytes: AtomicU64,
    pub write_bytes: AtomicU64,
    address: Mutex<String>,
}

const KEY: &str = "sv=2022-11-02&sig=s3cret%3D";

impl Azure {
    pub fn start() -> Arc<Azure> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let azure = Arc::new(Azure::default());
        *lock(&azure.address) = format!("http://{}/account/data?{KEY}", listener.local_addr().unwrap());
        // It stops when the test does.
        let weak = Arc::downgrade(&azure);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let Some(azure) = weak.upgrade() else { return };
                std::thread::spawn(move || azure.talk(stream));
            }
        });
        azure
    }

    pub fn address(&self) -> String {
        lock(&self.address).clone()
    }

    pub fn names(&self) -> Vec<String> {
        lock(&self.blobs).keys().cloned().collect()
    }

    fn talk(&self, stream: TcpStream) {
        stream.set_nodelay(true).unwrap();
        let mut stream = BufReader::new(stream);
        loop {
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                if !stream.read_line(&mut head).is_ok_and(|n| n > 0) {
                    return;
                }
            }
            let fields: Vec<(&str, &str)> = head.lines().skip(1).filter_map(|l| l.split_once(": ")).collect();
            let find = |name: &str| find(&fields, name);
            let mut body = vec![0; find("content-length").map_or(0, |l| l.parse().unwrap())];
            if stream.read_exact(&mut body).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(self.slow.load(Ordering::Relaxed)));
            let mut words = head.split(' ');
            let (method, url) = (words.next().unwrap(), words.next().unwrap());
            let count = self.count.fetch_add(1, Ordering::Relaxed) + 1;
            match method {
                "GET" => { self.reads.fetch_add(1, Ordering::Relaxed); }
                "PUT" | "DELETE" => {
                    self.writes.fetch_add(1, Ordering::Relaxed);
                    self.write_bytes.fetch_add(body.len() as u64, Ordering::Relaxed);
                }
                _ => {}
            }
            let bad = self.bad.load(Ordering::Relaxed);
            let how = if bad > 0 && count.is_multiple_of(bad) { count / bad % 3 + 1 } else { 0 };
            // It never came, it was too busy, or the answer is lost.
            if how == 1 {
                return;
            }
            let (status, said) = if how == 2 { (503, code("ServerBusy")) } else { self.answer(method, url, &fields, &body) };
            if method == "GET" && (200..300).contains(&status) {
                self.read_bytes.fetch_add(said.len() as u64, Ordering::Relaxed);
            }
            if how == 3 {
                return;
            }
            let start = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n", said.len());
            if stream.get_mut().write_all(&[start.as_bytes(), &said].concat()).is_err() {
                return;
            }
        }
    }

    fn answer(&self, method: &str, url: &str, fields: &[(&str, &str)], body: &[u8]) -> (u16, Vec<u8>) {
        let find = |name: &str| find(fields, name);
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        assert!(query.ends_with(KEY), "{url}");
        assert!(find("x-ms-version").is_some() && find("x-ms-date").unwrap().ends_with(" GMT"));
        let part = |name: &str| query.split('&').find_map(|p| p.strip_prefix(name)?.strip_prefix('='));
        let name = path.strip_prefix("/account/data").unwrap().trim_start_matches('/').to_string();
        if name.is_empty() {
            assert_eq!(part("restype"), Some("container"));
            let mut container = lock(&self.container);
            if method == "PUT" {
                let had = std::mem::replace(&mut *container, true);
                return if had { (409, code("ContainerAlreadyExists")) } else { (201, vec![]) };
            }
            if !*container {
                return (404, code("ContainerNotFound"));
            }
            let prefix = part("prefix").unwrap().replace("%2F", "/");
            let blobs = lock(&self.blobs);
            let names = blobs.keys().filter(|n| n.starts_with(&prefix));
            let names: String = names.map(|n| format!("<Blob><Name>{n}</Name></Blob>")).collect();
            return (200, format!("<?xml version=\"1.0\"?><EnumerationResults><Blobs>{names}</Blobs></EnumerationResults>").into());
        }
        let mut blobs = lock(&self.blobs);
        if method == "PUT" && part("comp").is_none() {
            assert_eq!(find("x-ms-blob-type"), Some("AppendBlob"));
            if blobs.contains_key(&name) && find("If-None-Match") == Some("*") {
                return (409, code("BlobAlreadyExists"));
            }
            blobs.insert(name, Blob { appends: Some(0), ..Blob::default() });
            return (201, vec![]);
        }
        if let (Some("block"), Some(id)) = (part("comp"), part("blockid")) {
            blobs.entry(format!("{name} (not done)")).or_default().pieces.insert(id.replace("%3D", "="), body.to_vec());
            return (201, vec![]);
        }
        if part("comp") == Some("blocklist") {
            if blobs.contains_key(&name) && find("If-None-Match") == Some("*") {
                return (409, code("BlobAlreadyExists"));
            }
            let Some(Blob { pieces, .. }) = blobs.remove(&format!("{name} (not done)")) else {
                // For the second time.
                return (201, vec![]);
            };
            let text = String::from_utf8(body.to_vec()).unwrap();
            let ids = text.split("<Latest>").skip(1).map(|p| p.split("</Latest>").next().unwrap());
            let bytes = ids.flat_map(|id| pieces[id].clone()).collect();
            blobs.insert(name, Blob { bytes, ..Blob::default() });
            return (201, vec![]);
        }
        let Some(blob) = blobs.get_mut(&name) else { return (404, code("BlobNotFound")) };
        let now = Instant::now();
        if blob.lease.as_ref().is_some_and(|(_, until, _)| *until < now) {
            blob.lease = None;
        }
        let lease = blob.lease.as_ref().map(|(id, ..)| id.as_str());
        match (method, part("comp")) {
            ("GET", None) => {
                let range = find("x-ms-range").unwrap().strip_prefix("bytes=").unwrap();
                let (from, to) = range.split_once('-').unwrap();
                let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
                if from >= blob.bytes.len() {
                    return (416, code("InvalidRange"));
                }
                (206, blob.bytes[from..blob.bytes.len().min(to + 1)].to_vec())
            }
            ("PUT", Some("appendblock")) => {
                let given = find("x-ms-lease-id");
                if given != lease {
                    return (412, code(if given.is_some() { "LeaseLost" } else { "LeaseIdMissing" }));
                }
                let at: usize = find("x-ms-blob-condition-appendpos").unwrap().parse().unwrap();
                if at != blob.bytes.len() {
                    return (412, code("AppendPositionConditionNotMet"));
                }
                assert!(!body.is_empty() && body.len() <= 100 << 20);
                blob.bytes.extend_from_slice(body);
                *blob.appends.as_mut().expect("only a log can grow") += 1;
                (201, vec![])
            }
            ("PUT", Some("lease")) => match find("x-ms-lease-action").unwrap() {
                "acquire" => {
                    let id = find("x-ms-proposed-lease-id").unwrap().to_string();
                    if lease.is_some_and(|l| l != id) {
                        return (409, code("LeaseAlreadyPresent"));
                    }
                    let seconds: u64 = find("x-ms-lease-duration").unwrap().parse().unwrap();
                    assert!((15..=60).contains(&seconds) && id.len() == 36);
                    blob.lease = Some((id, now + Duration::from_secs(seconds), seconds));
                    (201, vec![])
                }
                "release" if lease == find("x-ms-lease-id") => {
                    blob.lease = None;
                    (200, vec![])
                }
                _ => (409, code("LeaseIdMismatchWithLeaseOperation")),
            },
            ("DELETE", None) => {
                blobs.remove(&name);
                (202, vec![])
            }
            other => panic!("{other:?}"),
        }
    }
}

fn find<'a>(fields: &[(&str, &'a str)], name: &str) -> Option<&'a str> {
    fields.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, value)| *value)
}

fn code(code: &str) -> Vec<u8> {
    format!("<?xml version=\"1.0\"?><Error><Code>{code}</Code><Message>x</Message></Error>").into()
}
