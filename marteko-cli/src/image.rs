//! A container image: one program on an empty Linux. Docker is not needed to make it.
//! The file is an OCI layout that `docker load` understands too.

use std::io::Write;

use marteko::json::Json;

/// Nobody special: the program cannot change its own container.
const USER: u32 = 65532;
/// The folder that a database is kept in.
pub const DATA: &str = "/data";

/// What the image is like, next to the program itself.
pub struct Wanted<'a> {
    /// `shop:1`
    pub name: &'a str,
    /// `amd64` or `arm64`
    pub processor: &'a str,
    pub environment: &'a [(&'a str, &'a str)],
    /// It listens on port 8080.
    pub server: bool,
}

/// A piece of an image. Its name is the hash of what is in it.
pub struct Blob {
    pub kind: &'static str,
    pub digest: String,
    pub bytes: Vec<u8>,
}

impl Blob {
    fn new(kind: &'static str, bytes: Vec<u8>) -> Blob {
        Blob { kind, digest: format!("sha256:{}", sha256(&bytes)), bytes }
    }

    fn describe(&self) -> Vec<(&'static str, Json)> {
        vec![
            ("mediaType", text(self.kind)),
            ("digest", text(&self.digest)),
            ("size", Json::Number(self.bytes.len() as f64)),
        ]
    }

    fn path(&self) -> String {
        format!("blobs/{}", self.digest.replace(':', "/"))
    }
}

pub struct Image {
    pub layer: Blob,
    pub config: Blob,
    pub manifest: Blob,
}

fn text(s: &str) -> Json {
    Json::String(s.to_string())
}

fn list<'a>(texts: impl IntoIterator<Item = &'a str>) -> Json {
    Json::Array(texts.into_iter().map(text).collect())
}

fn object(fields: Vec<(&str, Json)>) -> Json {
    Json::object(fields)
}

impl Image {
    /// The same program always gives the same image: there are no dates in it.
    pub fn new(program: &[u8], wanted: &Wanted) -> Result<Image, String> {
        let mut files = Vec::new();
        entry(&mut files, "data/", b'5', 0o755, USER, &[])?;
        entry(&mut files, "tmp/", b'5', 0o1777, 0, &[])?;
        entry(&mut files, "app", b'0', 0o755, 0, program)?;
        end(&mut files);
        let files_hash = format!("sha256:{}", sha256(&files));
        let mut zip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        let zipped = zip.write_all(&files).and_then(|()| zip.finish()).map_err(|e| e.to_string())?;
        let layer = Blob::new("application/vnd.oci.image.layer.v1.tar+gzip", zipped);

        let environment: Vec<String> =
            wanted.environment.iter().map(|(name, value)| format!("{name}={value}")).collect();
        let mut run = vec![
            ("User", text(&format!("{USER}:{USER}"))),
            ("Env", list(environment.iter().map(String::as_str))),
            ("Entrypoint", list(["/app"])),
            ("WorkingDir", text(DATA)),
        ];
        if wanted.server {
            run.push(("ExposedPorts", object(vec![("8080/tcp", object(vec![]))])));
        }
        let config = object(vec![
            ("architecture", text(wanted.processor)),
            ("os", text("linux")),
            ("config", object(run)),
            ("rootfs", object(vec![("type", text("layers")), ("diff_ids", list([files_hash.as_str()]))])),
        ]);
        let config =
            Blob::new("application/vnd.oci.image.config.v1+json", config.to_string().into_bytes());

        const MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
        let manifest = object(vec![
            ("schemaVersion", Json::Number(2.0)),
            ("mediaType", text(MANIFEST)),
            ("config", object(config.describe())),
            ("layers", Json::Array(vec![object(layer.describe())])),
        ]);
        let manifest = Blob::new(MANIFEST, manifest.to_string().into_bytes());
        Ok(Image { layer, config, manifest })
    }

    /// The image as one file, for `docker load` and other tools.
    pub fn file(&self, wanted: &Wanted) -> Result<Vec<u8>, String> {
        let mut here = self.manifest.describe();
        let tag = wanted.name.rsplit_once(':').map_or("latest", |(_, tag)| tag);
        here.push((
            "annotations",
            object(vec![
                ("io.containerd.image.name", text(&full_name(wanted.name))),
                ("org.opencontainers.image.ref.name", text(tag)),
            ]),
        ));
        here.push((
            "platform",
            object(vec![("architecture", text(wanted.processor)), ("os", text("linux"))]),
        ));
        let index = object(vec![
            ("schemaVersion", Json::Number(2.0)),
            ("manifests", Json::Array(vec![object(here)])),
        ]);
        // What older versions of Docker read.
        let docker = Json::Array(vec![object(vec![
            ("Config", text(&self.config.path())),
            ("RepoTags", list([wanted.name])),
            ("Layers", list([self.layer.path().as_str()])),
        ])]);

        let mut out = Vec::new();
        let mut add = |name: &str, bytes: &[u8]| entry(&mut out, name, b'0', 0o644, 0, bytes);
        add("oci-layout", br#"{"imageLayoutVersion":"1.0.0"}"#)?;
        add("index.json", index.to_string().as_bytes())?;
        add("manifest.json", docker.to_string().as_bytes())?;
        for blob in [&self.manifest, &self.config, &self.layer] {
            add(&blob.path(), &blob.bytes)?;
        }
        end(&mut out);
        Ok(out)
    }
}

/// Docker finds `shop:1` under its full name.
fn full_name(name: &str) -> String {
    match name.split_once('/') {
        None => format!("docker.io/library/{name}"),
        Some((host, _)) if host.contains(['.', ':']) || host == "localhost" => name.to_string(),
        Some(_) => format!("docker.io/{name}"),
    }
}

/// Adds a file or a folder to a tar file (POSIX `ustar`).
fn entry(out: &mut Vec<u8>, name: &str, kind: u8, mode: u32, owner: u32, bytes: &[u8]) -> Result<(), String> {
    // Eleven digits of eight.
    if name.len() > 100 || bytes.len() >= 1 << 33 {
        return Err(format!("{name} does not fit in an image"));
    }
    let mut head = [0u8; 512];
    let mut put = |at: usize, text: &str| head[at..at + text.len()].copy_from_slice(text.as_bytes());
    put(0, name);
    put(100, &format!("{mode:07o}"));
    put(108, &format!("{owner:07o}"));
    put(116, &format!("{owner:07o}"));
    put(124, &format!("{:011o}", bytes.len()));
    put(136, &format!("{:011o}", 0));
    // The sum counts itself as eight spaces.
    put(148, "        ");
    put(257, "ustar\x0000");
    head[156] = kind;
    let sum: u32 = head.iter().map(|b| u32::from(*b)).sum();
    head[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    out.extend_from_slice(&head);
    out.extend_from_slice(bytes);
    out.resize(out.len().next_multiple_of(512), 0);
    Ok(())
}

fn end(out: &mut Vec<u8>) {
    out.resize(out.len() + 1024, 0);
}

/// SHA-256 (FIPS 180-4), as hexadecimal text.
pub fn sha256(message: &[u8]) -> String {
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let (blocks, rest) = message.as_chunks::<64>();
    blocks.iter().for_each(|block| mix(&mut state, block));
    let mut last = rest.to_vec();
    last.push(0x80);
    while last.len() % 64 != 56 {
        last.push(0);
    }
    last.extend_from_slice(&(message.len() as u64 * 8).to_be_bytes());
    last.as_chunks::<64>().0.iter().for_each(|block| mix(&mut state, block));
    state.iter().map(|word| format!("{word:08x}")).collect()
}

fn mix(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (word, bytes) in w.iter_mut().zip(block.as_chunks().0) {
        *word = u32::from_be_bytes(*bytes);
    }
    for i in 16..64 {
        let (x, y) = (w[i - 15], w[i - 2]);
        let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
        let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for (k, w) in K.iter().zip(w) {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let one = h.wrapping_add(s1).wrapping_add((e & f) ^ (!e & g)).wrapping_add(*k).wrapping_add(w);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let two = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
        (h, g, f, e) = (g, f, e, d.wrapping_add(one));
        (d, c, b, a) = (c, b, a, one.wrapping_add(two));
    }
    for (s, new) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *s = s.wrapping_add(new);
    }
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

#[cfg(test)]
pub mod tests {
    use super::*;

    const WANTED: Wanted = Wanted {
        name: "shop:1",
        processor: "amd64",
        environment: &[("PORT", "8080")],
        server: true,
    };

    pub fn small() -> Image {
        Image::new(b"a program", &WANTED).unwrap()
    }

    #[test]
    fn known_hashes() {
        assert_eq!(sha256(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        // The length does not fit in the same block any more.
        let two = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(sha256(two), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    }

    #[test]
    fn the_same_program_gives_the_same_image() {
        assert_eq!(small().manifest.digest, small().manifest.digest);
        let other = Image::new(b"another", &WANTED).unwrap();
        assert_ne!(small().manifest.digest, other.manifest.digest);
    }

    #[test]
    fn the_file_names_every_piece() {
        let image = small();
        let file = image.file(&WANTED).unwrap();
        assert_eq!(file.len() % 512, 0);
        let all = String::from_utf8_lossy(&file);
        for blob in [&image.layer, &image.config, &image.manifest] {
            assert!(all.contains(&blob.path()), "{} is missing", blob.kind);
        }
        assert!(all.contains("docker.io/library/shop:1"));
        let config = String::from_utf8(image.config.bytes).unwrap();
        assert!(config.contains("PORT=8080") && config.contains("65532:65532"), "{config}");
    }

    #[test]
    fn full_names() {
        assert_eq!(full_name("shop:1"), "docker.io/library/shop:1");
        assert_eq!(full_name("bo/shop:1"), "docker.io/bo/shop:1");
        assert_eq!(full_name("shop.azurecr.io/shop:1"), "shop.azurecr.io/shop:1");
    }
}
