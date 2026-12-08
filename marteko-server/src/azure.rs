//! Secrets from Azure Key Vault, and who this server is for Azure.
//!
//! The server shows who it is with a token. On Azure, the platform gives one to the
//! server itself (a managed identity), so there is no password anywhere. On your own
//! computer, it is the one of `az login`.

use std::collections::HashMap;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use marteko::json::{Json, parse};
use crate::client::{Ask, query};

/// How often to try, when Azure is busy or the network is not there yet.
const TRIES: u32 = 4;

/// Gives a value from the environment, when it is there.
type Outside = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Who this server is.
pub(crate) struct Identity {
    web: Web,
    /// What the environment says about it.
    outside: Outside,
    /// The place that gives a token to a virtual machine.
    machine: String,
}

/// Shows who this is, until then.
pub(crate) struct Token {
    pub text: String,
    #[cfg_attr(not(feature = "own-azure"), allow(dead_code))]
    pub until: Instant,
}

#[cfg_attr(not(feature = "secrets"), allow(dead_code))]
pub(crate) struct KeyVault {
    address: String,
    who: Identity,
    /// The token, once it was asked. An error stays one: asking again for every
    /// secret would only take time.
    token: Option<Result<String, String>>,
    known: HashMap<String, String>,
}

#[cfg_attr(not(feature = "secrets"), allow(dead_code))]
impl KeyVault {
    pub fn new(address: &str) -> KeyVault {
        KeyVault {
            address: address.to_string(),
            who: Identity::new(),
            token: None,
            known: HashMap::new(),
        }
    }

    pub fn secret(&mut self, name: &str) -> Result<String, String> {
        if let Some(value) = self.known.get(name) {
            return Ok(value.clone());
        }
        let vault = &self.address;
        let host = vault.strip_prefix("https://").unwrap_or("");
        // Only a test has its vault on this computer.
        let local = cfg!(test) && vault.starts_with("http://127.0.0.1:");
        if host.is_empty() && !local {
            return Err(format!(
                "the address of the vault must start with https://, and this is \"{vault}\""
            ));
        }
        if self.token.is_none() {
            self.token = Some(self.who.token(&resource(host)).map(|t| t.text));
        }
        let token = self.token.clone().expect("it was asked")?;
        let url = format!("{vault}/secrets/{name}?api-version=7.4");
        let (status, reply) = self
            .who
            .web
            .get(&url, &[("Authorization", &format!("Bearer {token}"))], true)
            .map_err(|e| format!("cannot reach the vault {vault}: {e}"))?;
        let code = reply.get("error").get("innererror").get("code").as_str().unwrap_or("");
        match (status, reply.get("value").as_str()) {
            (200, Some(value)) => {
                self.known.insert(name.into(), value.into());
                Ok(value.into())
            }
            (403, _) if code == "SecretDisabled" => {
                Err(format!("the secret \"{name}\" is turned off in {vault}"))
            }
            (401 | 403, _) => Err(format!(
                "this server may not read the secret \"{name}\" in {vault}. Give it the role \"Key Vault Secrets User\" there, and see whether the firewall of the vault lets it in"
            )),
            (404, _) => Err(format!("there is no secret \"{name}\" in {vault}")),
            _ => Err(format!("{vault} answers {status}{}", why(&reply))),
        }
    }
}

impl Identity {
    pub fn new() -> Identity {
        Identity {
            web: Web::new(Duration::from_millis(500)),
            outside: Box::new(|name| std::env::var(name).ok().filter(|v| !v.is_empty())),
            machine: "http://169.254.169.254".into(),
        }
    }

    /// A token for something in Azure. The same order as the libraries of Azure.
    pub fn token(&self, resource: &str) -> Result<Token, String> {
        let outside = |name: &str| (self.outside)(name);
        let client = outside("AZURE_CLIENT_ID");
        if let (Some(tenant), Some(id)) = (outside("AZURE_TENANT_ID"), &client) {
            let proof = if let Some(secret) = outside("AZURE_CLIENT_SECRET") {
                Some(vec![("client_secret", secret)])
            } else if let Some(file) = outside("AZURE_FEDERATED_TOKEN_FILE") {
                // Kubernetes
                let token = std::fs::read_to_string(&file)
                    .map_err(|e| format!("cannot read {file}: {e}"))?;
                let kind = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";
                Some(vec![
                    ("client_assertion_type", kind.into()),
                    ("client_assertion", token.trim().into()),
                ])
            } else {
                None
            };
            if let Some(mut form) = proof {
                form.push(("grant_type", "client_credentials".into()));
                form.push(("client_id", id.clone()));
                form.push(("scope", format!("{resource}/.default")));
                let host = outside("AZURE_AUTHORITY_HOST")
                    .unwrap_or("https://login.microsoftonline.com".into());
                let url = format!("{}/{tenant}/oauth2/v2.0/token", host.trim_end_matches('/'));
                return token_of(self.web.post(&url, &form));
            }
        }
        let which = client.map_or(String::new(), |id| format!("&client_id={id}"));
        // App Service, Functions and Container Apps
        if let (Some(url), Some(key)) = (outside("IDENTITY_ENDPOINT"), outside("IDENTITY_HEADER")) {
            let url = format!("{url}?api-version=2019-08-01&resource={resource}{which}");
            return token_of(self.web.get(&url, &[("X-IDENTITY-HEADER", &key)], false));
        }
        // A virtual machine. Anywhere else nobody answers here.
        let url = format!(
            "{}/metadata/identity/oauth2/token?api-version=2018-02-01&resource={resource}{which}",
            self.machine
        );
        let machine = token_of(self.web.get_once(&url, &[("Metadata", "true")]));
        machine.or_else(|_| az_login(resource)).map_err(|e| {
            format!("Azure does not know who this server is. On Azure, turn on its managed identity; on your own computer, run `az login` ({e})")
        })
    }
}

/// `my-vault.vault.azure.net` belongs to `https://vault.azure.net`. China and the
/// government of the US have their own.
#[cfg_attr(not(feature = "secrets"), allow(dead_code))]
fn resource(host: &str) -> String {
    match host.split_once('.') {
        Some((_, rest)) if rest.starts_with("vault.") => format!("https://{rest}"),
        _ => "https://vault.azure.net".into(),
    }
}

fn token_of(reply: Result<(u16, Json), String>) -> Result<Token, String> {
    let (status, reply) = reply.map_err(|e| format!("cannot get a token from Azure: {e}"))?;
    match reply.get("access_token").as_str() {
        Some(text) if status == 200 => {
            // Some give a number, and others a text.
            let number = |name: &str| {
                let value = reply.get(name);
                value.as_str().and_then(|t| t.parse::<u64>().ok()).or_else(|| value.as_f64().map(|n| n as u64))
            };
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs());
            let left = number("expires_in").or_else(|| number("expires_on").map(|on| on.saturating_sub(now)));
            Ok(Token { text: text.into(), until: Instant::now() + Duration::from_secs(left.unwrap_or(300).min(86_400)) })
        }
        _ => Err(format!("Azure gives no token: it answers {status}{}", why(&reply))),
    }
}

/// What Azure says about a problem: the first line.
fn why(reply: &Json) -> String {
    let error = reply.get("error");
    let said = error.get("message").as_str();
    let said = said.or(reply.get("error_description").as_str()).or(reply.get("message").as_str());
    match said.or(error.as_str()).and_then(|s| s.lines().next()) {
        Some(line) => format!(", \"{line}\""),
        None => String::new(),
    }
}

/// The token of whoever is logged in on this computer.
fn az_login(resource: &str) -> Result<Token, String> {
    let args = ["account", "get-access-token", "--output", "json", "--resource", resource];
    // On Windows it is a script.
    let mut az = Command::new(if cfg!(windows) { "az.cmd" } else { "az" });
    let out = az.args(args).output().map_err(|_| "the program `az` is not there".to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let token = parse(&text).ok().and_then(|t| t.get("accessToken").as_str().map(String::from));
    token
        .filter(|_| out.status.success())
        // It always has at least 5 minutes left.
        .map(|text| Token { text, until: Instant::now() + Duration::from_secs(300) })
        .ok_or_else(|| "nobody is logged in with `az`".into())
}

/// Questions to Azure.
struct Web {
    pause: Duration,
}

impl Web {
    fn new(pause: Duration) -> Web {
        Web { pause }
    }

    /// `far`: through the proxy of the company, when the environment names one. Or else
    /// it goes straight to the platform itself.
    fn get(&self, url: &str, headers: &[(&str, &str)], far: bool) -> Result<(u16, Json), String> {
        self.again(|| ask("GET", url, headers, None, far))
    }

    fn get_once(&self, url: &str, headers: &[(&str, &str)]) -> Result<(u16, Json), String> {
        ask("GET", url, headers, None, false)
    }

    fn post(&self, url: &str, form: &[(&str, String)]) -> Result<(u16, Json), String> {
        let form: Vec<String> = form.iter().map(|(n, v)| format!("{n}={}", query(v))).collect();
        self.again(|| ask("POST", url, &[], Some(&form.join("&")), true))
    }

    /// Tries again when that can help.
    fn again(&self, ask: impl Fn() -> Result<(u16, Json), String>) -> Result<(u16, Json), String> {
        let mut pause = self.pause;
        for _ in 1..TRIES {
            match ask() {
                Ok((status, reply)) if status != 429 && status < 500 => return Ok((status, reply)),
                _ => std::thread::sleep(pause),
            }
            pause *= 2;
        }
        ask()
    }
}

fn ask(method: &str, url: &str, headers: &[(&str, &str)], form: Option<&str>, far: bool) -> Result<(u16, Json), String> {
    let ask = Ask {
        method,
        url,
        headers: headers.to_vec(),
        body: form.map(|f| ("application/x-www-form-urlencoded", f.as_bytes())),
        until: Instant::now() + Duration::from_secs(15),
        patience: Duration::from_secs(if far { 15 } else { 1 }),
        // A token goes to this address and to no other.
        redirects: 0,
        most: crate::client::MAX_REPLY,
        far,
    };
    let came = ask.run().map_err(|e| e.to_string())?;
    // A proxy in between can answer with a page.
    Ok((came.status, parse(&came.text()).unwrap_or(Json::Null)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    type Seen = Arc<Mutex<Vec<String>>>;

    /// Stands in for Azure: the vault, and who gives tokens. Keeps what was asked.
    fn azure(answer: impl Fn(&str, usize) -> (u16, &'static str) + Send + 'static) -> (String, Seen) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let seen = Seen::default();
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = BufReader::new(stream.unwrap());
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut head).unwrap() == 0 {
                        break;
                    }
                }
                let lower = head.to_lowercase();
                let length = lower.split("content-length: ").nth(1);
                let length = length.and_then(|l| l.lines().next()?.parse().ok());
                let mut body = vec![0; length.unwrap_or(0)];
                stream.read_exact(&mut body).unwrap();
                head.push_str(&String::from_utf8(body).unwrap());
                let count = {
                    let mut log = log.lock().unwrap();
                    log.push(head.clone());
                    log.len()
                };
                let (status, text) = answer(&head, count);
                let _ = write!(
                    stream.get_mut(),
                    "HTTP/1.1 {status} X\r\nLocation: /elsewhere\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        (address, seen)
    }

    fn vault(address: &str, outside: &[(&str, &str)]) -> KeyVault {
        let outside: HashMap<String, String> =
            outside.iter().map(|(n, v)| (n.to_string(), v.replace("HERE", address))).collect();
        let who = Identity {
            web: Web::new(Duration::from_millis(1)),
            outside: Box::new(move |name| outside.get(name).cloned()),
            machine: address.to_string(),
        };
        KeyVault { who, ..KeyVault::new(address) }
    }

    const APP_SERVICE: &[(&str, &str)] =
        &[("IDENTITY_ENDPOINT", "HERE/msi/token"), ("IDENTITY_HEADER", "h1")];

    #[test]
    fn on_app_service() {
        let (address, seen) = azure(|head, _| match head {
            h if h.starts_with("GET /msi/token") => (200, r#"{"access_token":"t1"}"#),
            h if h.starts_with("GET /secrets/mail-key?") => (200, r#"{"value":"s3cret"}"#),
            h if h.starts_with("GET /secrets/closed?") => (403, r#"{"error":{"code":"Forbidden"}}"#),
            h if h.starts_with("GET /secrets/off?") => {
                (403, r#"{"error":{"innererror":{"code":"SecretDisabled"}}}"#)
            }
            h if h.starts_with("GET /secrets/moved?") => (302, ""),
            _ => (404, "<html>"),
        });
        let mut v = vault(&address, &[APP_SERVICE, &[("AZURE_CLIENT_ID", "me")]].concat());
        assert_eq!(v.secret("mail-key").as_deref(), Ok("s3cret"));
        assert_eq!(v.secret("mail-key").as_deref(), Ok("s3cret"));
        assert!(v.secret("closed").unwrap_err().contains("Key Vault Secrets User"));
        assert!(v.secret("off").unwrap_err().contains("is turned off"));
        assert!(v.secret("none").unwrap_err().contains("there is no secret \"none\""));
        // The token does not go along to another address.
        assert!(v.secret("moved").unwrap_err().contains("answers 302"));

        let seen = seen.lock().unwrap();
        // One token, and every secret once.
        assert_eq!(seen.len(), 6, "{seen:?}");
        assert!(seen[0].contains("resource=https://vault.azure.net&client_id=me"), "{}", seen[0]);
        assert!(seen[0].to_lowercase().contains("x-identity-header: h1"));
        assert!(seen[1].to_lowercase().contains("authorization: bearer t1"));
    }

    #[test]
    fn it_tries_again() {
        let (address, seen) = azure(|head, count| match count {
            1 => (500, ""),
            3 => (429, ""),
            _ if head.starts_with("GET /msi") => (200, r#"{"access_token":"t"}"#),
            _ => (200, r#"{"value":"v"}"#),
        });
        assert_eq!(vault(&address, APP_SERVICE).secret("a").as_deref(), Ok("v"));
        assert_eq!(seen.lock().unwrap().len(), 4);

        // Without a token, it does not go on asking.
        let no = r#"{"error":"invalid_request","error_description":"No identity\nmore"}"#;
        let (address, seen) = azure(move |_, _| (400, no));
        let mut v = vault(&address, APP_SERVICE);
        for name in ["a", "b"] {
            let said = v.secret(name).unwrap_err();
            assert_eq!(said, "Azure gives no token: it answers 400, \"No identity\"");
        }
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn other_ways_in() {
        let answer = |head: &str, _: usize| match head {
            h if h.starts_with("GET /secrets/") => (200, r#"{"value":"v"}"#),
            _ => (200, r#"{"access_token":"t"}"#),
        };
        let (address, seen) = azure(answer);
        let app = [
            ("AZURE_TENANT_ID", "ten"),
            ("AZURE_CLIENT_ID", "me"),
            ("AZURE_AUTHORITY_HOST", "HERE/"),
        ];
        let mut v = vault(&address, &[&app[..], &[("AZURE_CLIENT_SECRET", "a&b")]].concat());
        assert_eq!(v.secret("a").as_deref(), Ok("v"));
        let asked = seen.lock().unwrap()[0].clone();
        assert!(asked.starts_with("POST /ten/oauth2/v2.0/token"), "{asked}");
        let form = "client_secret=a%26b&grant_type=client_credentials&client_id=me";
        assert!(asked.contains(form), "{asked}");
        assert!(asked.contains("vault.azure.net%2F.default"), "{asked}");

        let file = std::env::temp_dir().join(format!("marteko-token-{}", std::process::id()));
        std::fs::write(&file, "from-kubernetes\n").unwrap();
        let (address, seen) = azure(answer);
        let token = [("AZURE_FEDERATED_TOKEN_FILE", file.to_str().unwrap())];
        assert_eq!(vault(&address, &[&app[..], &token].concat()).secret("a").as_deref(), Ok("v"));
        assert!(seen.lock().unwrap()[0].contains("client_assertion=from-kubernetes&"));
        std::fs::remove_file(file).unwrap();

        let (address, seen) = azure(answer);
        assert_eq!(vault(&address, &[]).secret("a").as_deref(), Ok("v"));
        let asked = seen.lock().unwrap()[0].to_lowercase();
        assert!(asked.starts_with("get /metadata/identity") && asked.contains("metadata: true"));
    }

    #[test]
    fn addresses() {
        assert_eq!(resource("a.vault.azure.net"), "https://vault.azure.net");
        assert_eq!(resource("a.vault.azure.cn"), "https://vault.azure.cn");
        assert_eq!(resource("vault.example.com"), "https://vault.azure.net");
        let said = KeyVault::new("http://a.vault.azure.net").secret("a").unwrap_err();
        assert!(said.contains("must start with https://"), "{said}");
    }
}
