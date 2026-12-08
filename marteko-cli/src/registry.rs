//! Sends an image to a registry: Azure, AWS, Google, GitHub, Docker Hub or your own.
//! Docker is not needed. `curl` does the talking.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use marteko::json::{Json, parse};

use crate::image::{Blob, Image};

/// Azure and others: the password is a token, not one of a person.
const TOKEN_USER: &str = "00000000-0000-0000-0000-000000000000";

/// Where an image goes: `shop.azurecr.io/shop:1`.
#[derive(Debug, PartialEq)]
pub struct Address {
    host: String,
    name: String,
    tag: String,
}

impl Address {
    pub fn read(text: &str) -> Result<Address, String> {
        let example = "For example: shop.azurecr.io/shop:1";
        let (host, rest) = text
            .split_once('/')
            .filter(|(host, _)| host.contains(['.', ':']) || *host == "localhost")
            .ok_or_else(|| format!("`{text}` does not start with the address of a registry. {example}"))?;
        let (name, tag) = rest.split_once(':').unwrap_or((rest, "latest"));
        let good = |text: &str, also: &str| {
            !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || also.contains(c))
        };
        if !good(host, ".-:") || !good(name, "._-/") || !good(tag, "._-") {
            return Err(format!("`{text}` is not a good name for an image. {example}"));
        }
        if name.contains(|c: char| c.is_ascii_uppercase()) {
            return Err(format!("The name of an image has no capitals: {}", name.to_lowercase()));
        }
        Ok(Address { host: host.to_string(), name: name.to_string(), tag: tag.to_string() })
    }

    pub fn full(&self) -> String {
        format!("{}/{}:{}", self.host, self.name, self.tag)
    }

    /// Only a registry on this computer can do without HTTPS.
    fn root(&self) -> String {
        let computer = self.host.split(':').next().unwrap_or("");
        match computer {
            "localhost" | "127.0.0.1" => format!("http://{}", self.host),
            "docker.io" => "https://registry-1.docker.io".to_string(),
            _ => format!("https://{}", self.host),
        }
    }
}

/// Who sends it.
#[derive(Clone, Debug, PartialEq)]
struct Login {
    user: String,
    password: String,
}

/// Sends the image. `dir` is for files that are only needed now.
pub fn push(image: &Image, to: &Address, dir: &Path) -> Result<(), String> {
    push_as(image, to, dir, &|| find_login(&to.host))
}

fn push_as(
    image: &Image,
    to: &Address,
    dir: &Path,
    login: &dyn Fn() -> Option<Login>,
) -> Result<(), String> {
    let root = to.root();
    let mut line = Line { host: &to.host, dir, proof: Proof::None };
    let hello = line.call("GET", &format!("{root}/v2/"), &[], None)?;
    if hello.status == 401 {
        let asks = hello.header("www-authenticate").unwrap_or("").to_string();
        line.proof = prove(&line, &asks, to, login())?;
    } else if hello.status != 200 {
        return Err(hello.problem(to));
    }

    let repository = format!("{root}/v2/{}", to.name);
    for blob in [&image.layer, &image.config] {
        send_blob(&line, &root, &repository, blob, to)?;
    }
    let kind = format!("Content-Type: {}", image.manifest.kind);
    let address = format!("{repository}/manifests/{}", to.tag);
    let done = line.call("PUT", &address, &[&kind], Some(&image.manifest.bytes))?;
    if done.status == 201 { Ok(()) } else { Err(done.problem(to)) }
}

fn send_blob(line: &Line, root: &str, repository: &str, blob: &Blob, to: &Address) -> Result<(), String> {
    let there = line.call("HEAD", &format!("{repository}/blobs/{}", blob.digest), &[], None)?;
    if there.status == 200 {
        return Ok(()); // from an earlier version
    }
    let begun = line.call("POST", &format!("{repository}/blobs/uploads/"), &[], Some(b""))?;
    let place = begun.header("location").filter(|_| begun.status == 202);
    let place = place.ok_or_else(|| begun.problem(to))?;
    let place = if place.starts_with('/') { format!("{root}{place}") } else { place.to_string() };
    let sign = if place.contains('?') { '&' } else { '?' };
    let address = format!("{place}{sign}digest={}", blob.digest);
    // The place can be on another computer, which must not get the password.
    let stranger = Line { proof: Proof::None, ..*line };
    let line = if origin(&place) == origin(root) { line } else { &stranger };
    let kind = "Content-Type: application/octet-stream";
    let done = line.call("PUT", &address, &[kind], Some(&blob.bytes))?;
    if done.status == 201 { Ok(()) } else { Err(done.problem(to)) }
}

/// `https://shop.azurecr.io` of a longer address.
fn origin(address: &str) -> &str {
    let start = address.find("://").map_or(0, |at| at + 3);
    let end = address[start..].find(['/', '?']).map_or(address.len(), |at| start + at);
    &address[..end]
}

/// Does what the registry asks, so it knows who this is.
fn prove(line: &Line, asks: &str, to: &Address, login: Option<Login>) -> Result<Proof, String> {
    let (how, rest) = asks.split_once(' ').unwrap_or((asks, ""));
    if how.eq_ignore_ascii_case("basic") {
        return login.map(Proof::Password).ok_or_else(|| no_login(to));
    }
    let realm = field(rest, "realm").filter(|_| how.eq_ignore_ascii_case("bearer"));
    let realm = realm.ok_or_else(|| format!("{} asks for a login that Marteko does not know", to.host))?;
    if to.root().starts_with("https:") && !realm.starts_with("https://") {
        return Err(format!("{} wants your password without HTTPS, so it does not get it", to.host));
    }
    // Without a login, nobody may send an image.
    let login = login.ok_or_else(|| no_login(to))?;
    let sign = if realm.contains('?') { '&' } else { '?' };
    let service = field(rest, "service").map_or(String::new(), |s| format!("service={}&", escape(&s)));
    let scope = escape(&format!("repository:{}:pull,push", to.name));
    let asked = Line { proof: Proof::Password(login), ..*line };
    let answer = asked.call("GET", &format!("{realm}{sign}{service}scope={scope}"), &[], None)?;
    let json = parse(&answer.body).unwrap_or(Json::Null);
    let token = json.get("token").as_str().or_else(|| json.get("access_token").as_str());
    match token.filter(|_| answer.status == 200) {
        Some(token) => Ok(Proof::Token(token.to_string())),
        None => Err(answer.problem(to)),
    }
}

fn no_login(to: &Address) -> String {
    format!(
        "{} wants to know who you are. Log in with `docker login` or the tool of your cloud (az, aws, gcloud), or set MARTEKO_REGISTRY_USER and MARTEKO_REGISTRY_PASSWORD.",
        to.host
    )
}

/// A value from `realm="https://...",service="..."`.
fn field(text: &str, name: &str) -> Option<String> {
    let mut rest = text;
    while let Some((key, after)) = rest.split_once("=\"") {
        let (value, next) = after.split_once('"')?;
        if key.trim_matches([',', ' ']).eq_ignore_ascii_case(name) {
            return Some(value.to_string());
        }
        rest = next;
    }
    None
}

fn escape(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// ----------------------------------------------------------------------
// Talking
// ----------------------------------------------------------------------

enum Proof {
    None,
    Password(Login),
    Token(String),
}

struct Line<'a> {
    host: &'a str,
    dir: &'a Path,
    proof: Proof,
}

struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// What went wrong, in the words of the registry when it has some.
    fn problem(&self, to: &Address) -> String {
        let json = parse(&self.body).unwrap_or(Json::Null);
        let said = json.get("errors").as_array().first().and_then(|e| e.get("message").as_str());
        let said = said.map_or(String::new(), |s| format!(": {s}"));
        match self.status {
            401 | 403 => format!("You may not send {} ({}){said}", to.full(), self.status),
            404 => format!(
                "{} has no place for {} (404){said}. Some registries want you to make it first.",
                to.host, to.name
            ),
            status => format!("{} did not take the image ({status}){said}", to.host),
        }
    }
}

impl Line<'_> {
    fn call(&self, method: &str, address: &str, headers: &[&str], send: Option<&[u8]>) -> Result<Answer, String> {
        let file = |name: &str| self.dir.join(format!("{name}-{}", std::process::id()));
        let (sent, came) = (file("sent"), file("came"));
        let result = match send.map(|bytes| std::fs::write(&sent, bytes)) {
            Some(Err(e)) => Err(format!("Cannot write {}: {e}", sent.display())),
            given => self.curl(method, address, headers, given.map(|_| sent.as_path()), &came),
        };
        let _ = std::fs::remove_file(&sent);
        let _ = std::fs::remove_file(&came);
        result
    }

    fn curl(
        &self,
        method: &str,
        address: &str,
        headers: &[&str],
        send: Option<&Path>,
        came: &Path,
    ) -> Result<Answer, String> {
        let mut curl = Command::new("curl");
        // `-q` skips the settings of the user, and `-K -` reads ours: other programs
        // can see the arguments, so a password is never there.
        curl.args(["-q", "-sS", "--connect-timeout", "20", "-K", "-", "-D", "-", "-o"]).arg(came);
        match method {
            "HEAD" => curl.arg("-I"),
            _ => curl.args(["-X", method]),
        };
        if let Some(file) = send {
            let mut at = std::ffi::OsString::from("@");
            at.push(file);
            curl.args(["-H", "Expect:", "--data-binary"]).arg(at);
        }
        for header in headers {
            curl.args(["-H", header]);
        }
        let quote = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"").replace(['\r', '\n'], "");
        let mut secret = format!("url = \"{}\"\n", quote(address));
        match &self.proof {
            Proof::None => {}
            Proof::Password(l) => {
                secret.push_str(&format!("user = \"{}:{}\"\n", quote(&l.user), quote(&l.password)));
            }
            Proof::Token(t) => secret.push_str(&format!("header = \"Authorization: Bearer {}\"\n", quote(t))),
        }
        let out = with_input(&mut curl, &secret).map_err(|e| format!("Cannot run curl: {e}"))?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr);
            return Err(format!("Cannot reach {}: {}", self.host, why.trim()));
        }
        let body = std::fs::read(came).unwrap_or_default();
        read_answer(&String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&body).into_owned())
            .ok_or_else(|| format!("{} gave no answer that Marteko understands", self.host))
    }
}

/// A proxy can put an answer of its own before the real one: the last one counts.
fn read_answer(heads: &str, body: String) -> Option<Answer> {
    let heads = heads.replace("\r\n", "\n");
    let mut lines = heads.trim().rsplit("\n\n").next()?.lines();
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(name, value)| (name.to_string(), value.trim().to_string()))
        .collect();
    Some(Answer { status, headers, body })
}

fn with_input(command: &mut Command, input: &str) -> std::io::Result<std::process::Output> {
    let mut child =
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes())?;
    }
    child.wait_with_output()
}

// ----------------------------------------------------------------------
// Who are you
// ----------------------------------------------------------------------

/// Looks where a login can be: the environment, Docker, and the tool of the cloud.
fn find_login(host: &str) -> Option<Login> {
    let set = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    if let (Some(user), Some(password)) = (set("MARTEKO_REGISTRY_USER"), set("MARTEKO_REGISTRY_PASSWORD")) {
        return Some(Login { user, password });
    }
    from_docker(host).or_else(|| from_cloud(host))
}

fn from_docker(host: &str) -> Option<Login> {
    let folder = std::env::var_os("DOCKER_CONFIG").map(PathBuf::from).or_else(|| {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
        Some(Path::new(&home).join(".docker"))
    })?;
    let config = parse(&std::fs::read_to_string(folder.join("config.json")).ok()?).ok()?;
    // Docker knows Docker Hub by an older address.
    let host = if host == "docker.io" { "https://index.docker.io/v1/" } else { host };
    let helper = config.get("credHelpers").get(host).as_str().or_else(|| config.get("credsStore").as_str());
    if let Some(helper) = helper {
        let mut command = Command::new(format!("docker-credential-{helper}"));
        let out = with_input(command.arg("get"), host).ok().filter(|o| o.status.success());
        if let Some(out) = out {
            let json = parse(&String::from_utf8_lossy(&out.stdout)).ok()?;
            let part = |name: &str| json.get(name).as_str().map(String::from);
            return Some(with_token(part("Username")?, part("Secret")?));
        }
    }
    in_config(&config, host)
}

/// A login that Docker wrote in its file.
fn in_config(config: &Json, host: &str) -> Option<Login> {
    let entry = config.get("auths").get(host);
    if let Some(token) = entry.get("identitytoken").as_str().filter(|t| !t.is_empty()) {
        return Some(with_token("<token>".into(), token.into()));
    }
    let both = String::from_utf8(from_base64(entry.get("auth").as_str()?)?).ok()?;
    let (user, password) = both.split_once(':')?;
    Some(Login { user: user.to_string(), password: password.to_string() })
}

fn with_token(user: String, password: String) -> Login {
    let user = if user == "<token>" { TOKEN_USER.to_string() } else { user };
    Login { user, password }
}

/// Someone who is logged in to the cloud is also known to its registry.
fn from_cloud(host: &str) -> Option<Login> {
    let (user, tool, args) = cloud_tool(host)?;
    let out = Command::new(tool).args(args).stdin(Stdio::null()).output().ok()?;
    let password = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !password.is_empty()).then(|| Login { user: user.to_string(), password })
}

/// The command that gives a password for this registry, and the user it is for.
fn cloud_tool(host: &str) -> Option<(&'static str, &'static str, Vec<&str>)> {
    if let Some(name) = host.strip_suffix(".azurecr.io") {
        let az = if cfg!(windows) { "az.cmd" } else { "az" };
        let args = vec![
            "acr", "login", "--name", name, "--expose-token", "--output", "tsv", "--query", "accessToken",
        ];
        return Some((TOKEN_USER, az, args));
    }
    if host.ends_with(".amazonaws.com") {
        // 123456789.dkr.ecr.eu-west-1.amazonaws.com
        let region = host.split('.').nth(3)?;
        return Some(("AWS", "aws", vec!["ecr", "get-login-password", "--region", region]));
    }
    if host.ends_with("-docker.pkg.dev") || host == "gcr.io" || host.ends_with(".gcr.io") {
        let gcloud = if cfg!(windows) { "gcloud.cmd" } else { "gcloud" };
        return Some(("oauth2accesstoken", gcloud, vec!["auth", "print-access-token"]));
    }
    None
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut bits, mut have) = (0u32, 0);
    for b in text.trim_end_matches('=').bytes() {
        let value = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6 | u32::from(value)) & 0xff_ffff;
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
