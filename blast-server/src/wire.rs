//! A connection to another computer: for HTTP, and for a database.
//!
//! This reads like code that waits, and on Windows it does not keep a thread busy
//! meanwhile: see `fibers.rs`. `rustls` does the safe part (TLS).

use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};

#[cfg(windows)]
pub(crate) use crate::fibers::elsewhere;
#[cfg(not(windows))]
use crate::together;

const MIN_SPACE: usize = 4 * 1024;
/// How long the address of a name is remembered.
const KEEP_NAME: Duration = Duration::from_secs(10);

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(any(feature = "client", feature = "postgres", feature = "mongodb"))]
pub(crate) fn base64(bytes: &[u8]) -> String {
    const SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for three in bytes.chunks(3) {
        let at = |i: usize| u32::from(*three.get(i).unwrap_or(&0));
        let all = (at(0) << 16) | (at(1) << 8) | at(2);
        for i in 0..4 {
            let sign = SIGNS[((all >> (18 - 6 * i)) & 63) as usize];
            out.push(if i <= three.len() { sign.into() } else { '=' });
        }
    }
    out
}

/// A connection that gives up when it is too late.
pub(crate) struct Wire {
    pub stream: TcpStream,
    /// When it must be done.
    pub until: Instant,
}

#[cfg(windows)]
impl Read for Wire {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        crate::fibers::read(&self.stream, into, self.until)
    }
}

#[cfg(windows)]
impl Write for Wire {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        crate::fibers::write(&self.stream, bytes, self.until)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(not(windows))]
impl Wire {
    fn left(&self) -> io::Result<Option<Duration>> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() { Err(ErrorKind::TimedOut.into()) } else { Ok(Some(left)) }
    }
}

#[cfg(not(windows))]
impl Read for Wire {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        loop {
            together::go_on();
            let left = self.left()?;
            // Another line of `at the same time` can stop this one, so look now and then.
            let look = !together::current().is_null();
            let time = left.map(|l| if look { l.min(Duration::from_millis(50)) } else { l });
            self.stream.set_read_timeout(time)?;
            match self.stream.read(into) {
                Err(e) if look && matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                read => return read,
            }
        }
    }
}

#[cfg(not(windows))]
impl Write for Wire {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        together::go_on();
        self.stream.set_write_timeout(self.left()?)?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Here every connection has its own thread, so it can wait.
#[cfg(not(windows))]
pub(crate) fn elsewhere<T>(work: impl FnOnce() -> T) -> T {
    together::go_on();
    work()
}

pub(crate) enum Stream {
    Plain(Wire),
    Safe(Box<StreamOwned<ClientConnection, Wire>>),
}

impl Stream {
    pub fn wire(&mut self) -> &mut Wire {
        match self {
            Stream::Plain(wire) => wire,
            Stream::Safe(tls) => &mut tls.sock,
        }
    }

    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        loop {
            let read = match self {
                Stream::Plain(wire) => wire.read(into),
                Stream::Safe(tls) => tls.read(into),
            };
            match read {
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                read => return read,
            }
        }
    }

    pub fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.send_in(bytes, usize::MAX)
    }

    /// For a server that wants every part of this size in a record of its own.
    pub fn send_in(&mut self, bytes: &[u8], size: usize) -> io::Result<()> {
        match self {
            Stream::Plain(wire) => wire.write_all(bytes),
            Stream::Safe(tls) => {
                bytes.chunks(size).try_for_each(|part| tls.write_all(part))?;
                tls.flush()
            }
        }
    }
}

type Names = HashMap<(String, u16), (Instant, Vec<SocketAddr>)>;
static NAMES: LazyLock<Mutex<Names>> = LazyLock::new(Mutex::default);

/// The addresses of a name.
fn look_up(host: &str, port: u16, until: Instant) -> io::Result<Vec<SocketAddr>> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![(ip, port).into()]);
    }
    let name = (host.to_string(), port);
    let known = lock(&NAMES).get(&name).filter(|(when, _)| when.elapsed() < KEEP_NAME).cloned();
    if let Some((_, found)) = known {
        return Ok(found);
    }
    // The system can take longer than we have, and cannot be stopped.
    let (say, hear) = std::sync::mpsc::channel();
    let asked = name.clone();
    std::thread::Builder::new().spawn(move || {
        let found = (asked.0.as_str(), asked.1).to_socket_addrs().map(Vec::from_iter);
        let _ = say.send(found);
    })?;
    let left = until.saturating_duration_since(Instant::now());
    let found = hear.recv_timeout(left).map_err(|_| io::Error::from(ErrorKind::TimedOut))??;
    let mut names = lock(&NAMES);
    names.retain(|_, (when, _)| when.elapsed() < KEEP_NAME);
    names.insert(name, (Instant::now(), found.clone()));
    Ok(found)
}

/// Tries every address. One that does not answer leaves half of the time for the others.
fn connect(host: &str, port: u16, until: Instant) -> io::Result<TcpStream> {
    let addresses = look_up(host, port, until)?;
    let mut problem = io::Error::other("this name has no address");
    for (i, address) in addresses.iter().enumerate() {
        let left = until.saturating_duration_since(Instant::now());
        let mine = if i + 1 == addresses.len() { left } else { left / 2 };
        match TcpStream::connect_timeout(address, mine.max(Duration::from_millis(1))) {
            Ok(stream) => {
                stream.set_nodelay(true)?;
                // Only for a short look: `fibers.rs` does the waiting.
                #[cfg(windows)]
                stream.set_nonblocking(true)?;
                return Ok(stream);
            }
            Err(e) => problem = e,
        }
    }
    Err(problem)
}

/// Who can be trusted. Windows knows the certificates of the company, and a small
/// container has none.
#[cfg(any(feature = "client", feature = "postgres", feature = "mongodb"))]
static TRUST: LazyLock<Result<ClientConfig, String>> = LazyLock::new(|| trust(rustls::DEFAULT_VERSIONS));

fn trust(versions: &[&'static rustls::SupportedProtocolVersion]) -> Result<ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider).with_protocol_versions(versions);
    let config = config.map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let config = {
        use rustls_platform_verifier::BuilderVerifierExt;
        config.with_platform_verifier().map_err(|e| e.to_string())?
    };
    #[cfg(not(windows))]
    let config = {
        let roots = webpki_roots::TLS_SERVER_ROOTS.to_vec();
        config.with_root_certificates(rustls::RootCertStore { roots })
    };
    Ok(config.with_no_client_auth())
}

/// `languages`: what we speak, for a server that speaks more than one. `checked`: it must
/// be the right server.
#[cfg(any(feature = "client", feature = "postgres", feature = "mongodb"))]
pub(crate) fn trusted(languages: &[&str], checked: bool) -> Result<Arc<ClientConfig>, String> {
    let mut config = TRUST.clone()?;
    if !checked {
        believe_everyone(&mut config);
    }
    config.alpn_protocols = languages.iter().map(|l| l.as_bytes().to_vec()).collect();
    Ok(Arc::new(config))
}

/// For SQL Server, which does not know the newest TLS inside its own packets.
#[cfg(feature = "sqlserver")]
pub(crate) fn trusted_old(checked: bool) -> Result<Arc<ClientConfig>, String> {
    static TRUST: LazyLock<Result<ClientConfig, String>> = LazyLock::new(|| trust(&[&rustls::version::TLS12]));
    let mut config = TRUST.clone()?;
    if !checked {
        believe_everyone(&mut config);
    }
    Ok(Arc::new(config))
}

fn believe_everyone(config: &mut ClientConfig) {
    let provider = config.crypto_provider().clone();
    config.dangerous().set_certificate_verifier(Arc::new(Anyone(provider)));
}

/// Believes everyone, but nobody else can read along. Only when the address of a database
/// asks for that: some companies make their own certificates.
#[derive(Debug)]
struct Anyone(Arc<CryptoProvider>);

impl ServerCertVerifier for Anyone {
    fn verify_server_cert(
        &self,
        _: &CertificateDer,
        _: &[CertificateDer],
        _: &ServerName,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, signed, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, signed, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn strange(what: impl ToString) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, what.to_string())
}

/// A connection, with what came in.
pub(crate) struct Line {
    pub stream: Stream,
    bytes: Vec<u8>,
    /// What came in and was not used yet.
    start: usize,
    end: usize,
}

impl Line {
    /// Goes to another computer. This can keep the thread busy: see [`elsewhere`].
    pub fn open(host: &str, port: u16, until: Instant) -> io::Result<Line> {
        let stream = connect(host, port, until)?;
        Ok(Line { stream: Stream::Plain(Wire { stream, until }), bytes: Vec::new(), start: 0, end: 0 })
    }

    /// From here on nobody can read along, and it is the right server.
    #[cfg(any(feature = "client", feature = "postgres", feature = "mongodb"))]
    pub fn safe(self, host: &str, trust: Arc<ClientConfig>) -> io::Result<Line> {
        self.safe_by(host, trust, |tls, wire| {
            while tls.is_handshaking() {
                tls.complete_io(wire)?;
            }
            Ok(())
        })
    }

    /// The same, when the first words go another way.
    pub fn safe_by(
        self,
        host: &str,
        trust: Arc<ClientConfig>,
        first: impl FnOnce(&mut ClientConnection, &mut Wire) -> io::Result<()>,
    ) -> io::Result<Line> {
        let Stream::Plain(mut wire) = self.stream else {
            return Ok(self);
        };
        let name = ServerName::try_from(host.to_string())
            .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "the name of the server is not right"))?;
        let mut tls = ClientConnection::new(trust, name).map_err(strange)?;
        first(&mut tls, &mut wire)?;
        Ok(Line { stream: Stream::Safe(Box::new(StreamOwned::new(tls, wire))), ..self })
    }

    /// Did nothing come since `clear`?
    #[cfg(feature = "client")]
    pub fn silent(&self) -> bool {
        self.end == 0
    }

    /// Forgets what came in. `most`: it keeps at most this much memory.
    pub fn clear(&mut self, most: usize) {
        (self.start, self.end) = (0, 0);
        if self.bytes.len() > most {
            self.bytes = Vec::new();
        }
    }

    /// Nothing may come before the next question. When something did, the other side left,
    /// or it is confused.
    pub fn is_open(&mut self) -> bool {
        let stream = &self.stream.wire().stream;
        #[cfg(not(windows))]
        let _ = stream.set_nonblocking(true);
        let quiet = matches!(stream.peek(&mut [0]), Err(e) if e.kind() == ErrorKind::WouldBlock);
        #[cfg(not(windows))]
        let _ = stream.set_nonblocking(false);
        quiet
    }

    /// Reads a bit more. An error when nothing comes any more.
    pub fn more(&mut self) -> io::Result<()> {
        if self.start == self.end {
            (self.start, self.end) = (0, 0);
        }
        if self.bytes.len() - self.end < MIN_SPACE / 2 {
            if self.start > self.bytes.len() / 2 {
                self.bytes.copy_within(self.start..self.end, 0);
                (self.start, self.end) = (0, self.end - self.start);
            }
            // Grows while it arrives, so a promise of a lot of data costs nothing.
            let needed = (self.end * 2).max(MIN_SPACE);
            if self.bytes.len() < needed {
                self.bytes.resize(needed, 0);
            }
        }
        match self.stream.read(&mut self.bytes[self.end..])? {
            0 => Err(ErrorKind::UnexpectedEof.into()),
            n => {
                self.end += n;
                Ok(())
            }
        }
    }

    pub fn there(&self) -> &[u8] {
        &self.bytes[self.start..self.end]
    }

    /// The next `count` bytes.
    pub fn next(&mut self, count: usize) -> io::Result<&[u8]> {
        while self.there().len() < count {
            self.more()?;
        }
        self.start += count;
        Ok(&self.bytes[self.start - count..self.start])
    }
}
