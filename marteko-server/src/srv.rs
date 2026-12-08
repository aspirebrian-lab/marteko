//! `mongodb+srv://shop.abc.mongodb.net`: DNS says which servers are behind a name. Rust can
//! only look up an address, so this asks for the other kind of line itself.

use std::io;
#[cfg(not(windows))]
use std::time::Duration;

/// The servers behind `_mongodb._tcp.<host>`, with their ports.
pub(crate) fn servers(host: &str) -> io::Result<Vec<(String, u16)>> {
    let mut found = ask(&format!("_mongodb._tcp.{host}"))?;
    // Who answers for this name may not send us to someone else.
    let family = host.split_once('.').map_or(host, |(_, family)| family).to_ascii_lowercase();
    found.retain(|(name, _)| name.to_ascii_lowercase().ends_with(&format!(".{family}")));
    if found.is_empty() {
        return Err(io::Error::other("DNS knows no servers for this name"));
    }
    Ok(found)
}

#[cfg(windows)]
fn ask(name: &str) -> io::Result<Vec<(String, u16)>> {
    use std::ffi::c_void;
    use std::ptr::null_mut;

    /// As `DNS_RECORDW` of Windows, for this kind.
    #[repr(C)]
    struct Record {
        next: *mut Record,
        name: *mut u16,
        kind: u16,
        length: u16,
        flags: u32,
        keep: u32,
        reserved: u32,
        target: *const u16,
        priority: u16,
        weight: u16,
        port: u16,
        space: u16,
    }

    #[link(name = "dnsapi")]
    unsafe extern "system" {
        fn DnsQuery_W(name: *const u16, kind: u16, options: u32, extra: *mut c_void, found: *mut *mut Record, reserved: *mut c_void) -> i32;
        fn DnsFree(data: *mut c_void, kind: i32);
    }
    const SRV: u16 = 33;
    const RECORDS: i32 = 1;
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut first = null_mut();
    let mut out = Vec::new();
    // SAFETY: the name ends with a 0. Windows gives a list that is ours until `DnsFree`, and
    // a record of this kind always has a text that ends with a 0.
    unsafe {
        let error = DnsQuery_W(wide.as_ptr(), SRV, 0, null_mut(), &mut first, null_mut());
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        let mut at = first;
        while let Some(record) = at.as_ref() {
            if record.kind == SRV {
                let length = (0..).take_while(|i| *record.target.add(*i) != 0).count();
                let target = String::from_utf16_lossy(std::slice::from_raw_parts(record.target, length));
                out.push((target.trim_end_matches('.').to_string(), record.port));
            }
            at = record.next;
        }
        DnsFree(first.cast(), RECORDS);
    }
    Ok(out)
}

#[cfg(not(windows))]
fn ask(name: &str) -> io::Result<Vec<(String, u16)>> {
    let text = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let mut problem = io::Error::other("/etc/resolv.conf names no DNS server");
    let servers = text.lines().filter_map(|l| l.trim().strip_prefix("nameserver")).map(str::trim);
    for server in servers.filter_map(|s| s.parse::<std::net::IpAddr>().ok()) {
        // The first try can get lost on the way.
        for _ in 0..2 {
            match ask_one((server, 53).into(), name) {
                Ok(found) => return Ok(found),
                Err(e) => problem = e,
            }
        }
    }
    Err(problem)
}

#[cfg(not(windows))]
fn ask_one(server: std::net::SocketAddr, name: &str) -> io::Result<Vec<(String, u16)>> {
    use std::io::{Read, Write};
    const PATIENCE: Duration = Duration::from_secs(3);
    let strange = || io::Error::other("the DNS server says something strange");
    let id = crate::login::random::<2>();
    let question = question(id, name);
    let own: std::net::IpAddr = if server.is_ipv4() { [0, 0, 0, 0].into() } else { [0u16; 8].into() };
    let socket = std::net::UdpSocket::bind((own, 0))?;
    socket.set_read_timeout(Some(PATIENCE))?;
    socket.connect(server)?;
    socket.send(&question)?;
    let mut said = vec![0; 4096];
    let length = socket.recv(&mut said)?;
    said.truncate(length);
    // It did not fit: the same over TCP, with the length in front.
    if said.get(2).is_some_and(|flags| flags & 2 != 0) {
        let mut stream = std::net::TcpStream::connect_timeout(&server, PATIENCE)?;
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.write_all(&[&(question.len() as u16).to_be_bytes()[..], &question].concat())?;
        let mut size = [0; 2];
        stream.read_exact(&mut size)?;
        said = vec![0; u16::from_be_bytes(size).into()];
        stream.read_exact(&mut said)?;
    }
    if said.get(..2) != Some(&id) {
        return Err(strange());
    }
    answers(&said).ok_or_else(strange)
}

#[cfg(any(not(windows), test))]
fn question(id: [u8; 2], name: &str) -> Vec<u8> {
    let mut out = vec![id[0], id[1], 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for part in name.split('.') {
        out.push(part.len().min(63) as u8);
        out.extend(part.bytes().take(63));
    }
    out.extend([0, 0, 33, 0, 1]);
    out
}

/// What DNS found, or `None` when it is not a good answer.
#[cfg(any(not(windows), test))]
fn answers(said: &[u8]) -> Option<Vec<(String, u16)>> {
    let short = |at: usize| Some(u16::from_be_bytes(*said.get(at..)?.first_chunk()?));
    /// Gives the name, and where it ends.
    fn name(said: &[u8], mut at: usize) -> Option<(String, usize)> {
        let (mut out, mut end) = (String::new(), None);
        // A name can go on somewhere else, but not forever.
        for _ in 0..128 {
            let size = usize::from(*said.get(at)?);
            if size == 0 {
                return Some((out, end.unwrap_or(at + 1)));
            }
            if size >= 0xC0 {
                end = end.or(Some(at + 2));
                at = (size & 0x3F) << 8 | usize::from(*said.get(at + 1)?);
                continue;
            }
            if !out.is_empty() {
                out.push('.');
            }
            out.push_str(std::str::from_utf8(said.get(at + 1..at + 1 + size)?).ok()?);
            at += 1 + size;
        }
        None
    }
    let (questions, count) = (short(4)?, short(6)?);
    let mut at = 12;
    for _ in 0..questions {
        at = name(said, at)?.1 + 4;
    }
    let mut found = Vec::new();
    for _ in 0..count {
        at = name(said, at)?.1;
        let (kind, length) = (short(at)?, usize::from(short(at + 8)?));
        if kind == 33 {
            found.push((name(said, at + 16)?.0, short(at + 14)?));
        }
        at += 10 + length;
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_dns_says() {
        let mut said = question([1, 2], "_mongodb._tcp.shop.net");
        said[7] = 2;
        for (name, port) in [("a", 27017u16), ("b", 27018)] {
            // The name of the question again, and then `a.shop.net`, which ends there too.
            said.extend([0xC0, 12, 0, 33, 0, 1, 0, 0, 0, 9, 0, 10, 0, 0, 0, 0]);
            said.extend(port.to_be_bytes());
            said.extend([1, name.as_bytes()[0], 0xC0, 26]);
        }

        assert_eq!(answers(&said).unwrap(), [("a.shop.net".to_string(), 27017), ("b.shop.net".to_string(), 27018)]);
        assert!((0..said.len()).all(|end| answers(&said[..end]).is_none()));
        // A name that goes round and round.
        let mut round = question([1, 2], "a");
        round[7] = 1;
        round.extend([0xC0, round.len() as u8]);
        assert!(answers(&round).is_none());
    }
}
