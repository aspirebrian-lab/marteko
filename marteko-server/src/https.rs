//! HTTPS served by Marteko. The certificate and key are paths from `settings Https`.

use std::fmt;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;

/// A file changed when its length or write time changed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    length: u64,
    modified: SystemTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    certificate: Option<FileStamp>,
    key: Option<FileStamp>,
}

#[derive(Default)]
struct Cached {
    stamp: Option<Stamp>,
    active: Option<Arc<CertifiedKey>>,
}

/// Keeps the last good key if someone replaces a certificate incorrectly.
pub(crate) struct CertificateFiles {
    certificate: PathBuf,
    key: PathBuf,
    provider: Arc<rustls::crypto::CryptoProvider>,
    cached: Mutex<Cached>,
}

impl fmt::Debug for CertificateFiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CertificateFiles").finish_non_exhaustive()
    }
}

impl CertificateFiles {
    fn new(certificate: impl Into<PathBuf>, key: impl Into<PathBuf>) -> Result<Self, String> {
        let files = Self {
            certificate: certificate.into(),
            key: key.into(),
            provider: Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
            cached: Mutex::new(Cached::default()),
        };
        let stamp = files.stamp();
        let active = Arc::new(files.read_key()?);
        let mut cached = files.cached.lock().unwrap_or_else(|e| e.into_inner());
        cached.stamp = Some(stamp);
        cached.active = Some(active);
        drop(cached);
        Ok(files)
    }

    fn file_stamp(path: &Path) -> Option<FileStamp> {
        let metadata = fs::metadata(path).ok()?;
        Some(FileStamp {
            length: metadata.len(),
            modified: metadata.modified().ok()?,
        })
    }

    fn stamp(&self) -> Stamp {
        Stamp {
            certificate: Self::file_stamp(&self.certificate),
            key: Self::file_stamp(&self.key),
        }
    }

    fn read_key(&self) -> Result<CertifiedKey, String> {
        let certificate = File::open(&self.certificate).map_err(|e| {
            format!(
                "cannot read certificate file {}: {e}",
                self.certificate.display()
            )
        })?;
        let certificates = rustls_pemfile::certs(&mut BufReader::new(certificate))
            .collect::<Result<Vec<CertificateDer<'static>>, _>>()
            .map_err(|e| {
                format!(
                    "cannot read PEM certificate {}: {e}",
                    self.certificate.display()
                )
            })?;
        if certificates.is_empty() {
            return Err(format!(
                "certificate file {} has no PEM certificates",
                self.certificate.display()
            ));
        }
        let key_file = File::open(&self.key)
            .map_err(|e| format!("cannot read private key file {}: {e}", self.key.display()))?;
        let key: PrivateKeyDer<'static> =
            rustls_pemfile::private_key(&mut BufReader::new(key_file))
                .map_err(|e| format!("cannot read PEM private key {}: {e}", self.key.display()))?
                .ok_or_else(|| {
                    format!(
                        "private key file {} has no PEM private key",
                        self.key.display()
                    )
                })?;
        CertifiedKey::from_der(certificates, key, &self.provider)
            .map_err(|e| format!("certificate and private key do not match: {e}"))
    }

    fn active(&self) -> Option<Arc<CertifiedKey>> {
        let stamp = self.stamp();
        let mut cached = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        if cached.stamp.as_ref() != Some(&stamp) {
            cached.stamp = Some(stamp);
            match self.read_key() {
                Ok(key) => cached.active = Some(Arc::new(key)),
                Err(error) => {
                    crate::log::error(format_args!("cannot reload HTTPS certificate: {error}"))
                }
            }
        }
        cached.active.clone()
    }
}

impl ResolvesServerCert for CertificateFiles {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.active()
    }
}

pub(crate) fn config(
    certificate: String,
    key: String,
) -> Result<Arc<rustls::ServerConfig>, String> {
    let resolver = Arc::new(CertificateFiles::new(certificate, key)?);
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    Ok(Arc::new(config))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Instant;

    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
    use rustls::pki_types::{ServerName, UnixTime};
    use rustls::{
        ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned,
    };

    #[derive(Debug)]
    struct IgnoreTrust(Arc<CryptoProvider>);

    impl ServerCertVerifier for IgnoreTrust {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            certificate: &CertificateDer<'_>,
            signed: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            verify_tls12_signature(
                message,
                certificate,
                signed,
                &self.0.signature_verification_algorithms,
            )
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            certificate: &CertificateDer<'_>,
            signed: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            verify_tls13_signature(
                message,
                certificate,
                signed,
                &self.0.signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    fn client() -> Arc<ClientConfig> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        Arc::new(
            ClientConfig::builder()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(IgnoreTrust(provider)))
                .with_no_client_auth(),
        )
    }

    fn request(config: Arc<rustls::ServerConfig>) -> (Vec<u8>, Vec<u8>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let respond = |request: &crate::Request| {
                assert!(request.https);
                crate::Response::html("secure")
            };
            crate::threads::secure_connection(stream, &respond, false, config).unwrap();
        });
        // A fresh client prevents session resumption from hiding the certificate that a new
        // handshake received.
        let connection =
            ClientConnection::new(client(), ServerName::try_from("localhost").unwrap()).unwrap();
        let stream = TcpStream::connect(address).unwrap();
        let mut tls = StreamOwned::new(connection, stream);
        tls.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nX-Forwarded-Proto: http\r\n\r\n")
            .unwrap();
        let certificate = tls.conn.peer_certificates().unwrap()[0].as_ref().to_vec();
        let mut response = Vec::new();
        tls.read_to_end(&mut response).unwrap();
        server.join().unwrap();
        (certificate, response)
    }

    fn plain_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let respond = |request: &crate::Request| {
                assert!(!request.https);
                crate::Response::html("plain")
            };
            crate::threads::connection(stream, &respond, false).unwrap();
        });
        let mut stream = TcpStream::connect(address).unwrap();
        stream.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        assert!(String::from_utf8_lossy(&response).contains("plain"));
        server.join().unwrap();
    }

    #[test]
    #[ignore = "manual local latency comparison; run with --ignored --nocapture"]
    fn measure_https_request_cost() {
        let root = std::env::temp_dir().join(format!("marteko-https-bench-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let (certificate, key) = write_pair(&root, "localhost");
        let config = config(certificate.to_string_lossy().into_owned(), key.to_string_lossy().into_owned()).unwrap();
        let count = 100;
        plain_request();
        request(config.clone());
        let start = Instant::now();
        for _ in 0..count { plain_request(); }
        let plain = start.elapsed();
        let start = Instant::now();
        for _ in 0..count { request(config.clone()); }
        let tls = start.elapsed();
        eprintln!("{count} requests: HTTP {:?} ({:?}/request), HTTPS {:?} ({:?}/request), overhead {:.1}%",
            plain, plain / count, tls, tls / count, (tls.as_secs_f64() / plain.as_secs_f64() - 1.0) * 100.0);
        let _ = fs::remove_dir_all(root);
    }

    fn write_pair(root: &Path, name: &str) -> (PathBuf, PathBuf) {
        let pair = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
        let certificate = root.join("certificate.pem");
        let key = root.join("key.pem");
        fs::write(&certificate, pair.cert.pem()).unwrap();
        fs::write(&key, pair.signing_key.serialize_pem()).unwrap();
        (certificate, key)
    }

    #[test]
    fn new_certificate_works_without_restarting_the_server() {
        let root = std::env::temp_dir().join(format!("marteko-https-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let (certificate, key) = write_pair(&root, "localhost");
        let config = config(
            certificate.to_string_lossy().into_owned(),
            key.to_string_lossy().into_owned(),
        )
        .unwrap();
        let (first, response) = request(config.clone());
        assert!(String::from_utf8_lossy(&response).contains("secure"));

        write_pair(&root, "marteko.test");
        let (second, _) = request(config.clone());
        assert_ne!(first, second);

        fs::write(&certificate, b"not a certificate").unwrap();
        let (still_second, _) = request(config);
        assert_eq!(second, still_second);
        let _ = fs::remove_dir_all(root);
    }
}
