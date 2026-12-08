use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use super::*;
use crate::image::{sha256, tests::small};

type Seen = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// A small registry on this computer, which wants a token like the big ones.
fn registry() -> (String, Seen) {
    let door = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = door.local_addr().unwrap().to_string();
    let seen = Seen::default();
    let (me, kept) = (host.clone(), seen.clone());
    std::thread::spawn(move || {
        for stream in door.incoming() {
            let mut reader = BufReader::new(stream.unwrap());
            let mut head = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                head.push(line.trim().to_string());
            }
            let find = |name: &str| {
                let mut headers = head.iter().filter_map(|l| l.split_once(": "));
                headers.find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v)
            };
            let mut body = vec![0; find("content-length").map_or(0, |l| l.parse().unwrap())];
            reader.read_exact(&mut body).unwrap();
            let mut first = head[0].split(' ');
            let (method, address) = (first.next().unwrap(), first.next().unwrap());
            let who = find("authorization").unwrap_or("");
            let mut kept = kept.lock().unwrap();
            let (status, extra, text) = if address.starts_with("/token?") {
                // bo:se"cr\et
                let good = who == "Basic Ym86c2UiY3JcZXQ="
                    && address.ends_with("scope=repository%3Ashop%3Apull%2Cpush");
                (if good { 200 } else { 401 }, String::new(), r#"{"token":"good"}"#)
            } else if who != "Bearer good" {
                let asks = format!("WWW-Authenticate: Bearer realm=\"http://{me}/token\",service=\"me\"\r\n");
                (401, asks, r#"{"errors":[{"message":"who are you"}]}"#)
            } else if address == "/v2/" {
                (200, String::new(), "")
            } else if method == "HEAD" {
                (if kept.contains_key(address) { 200 } else { 404 }, String::new(), "")
            } else if method == "POST" {
                (202, "Location: /up/1?state=x\r\n".to_string(), "")
            } else {
                let name = match address.split_once("&digest=") {
                    Some((_, digest)) => format!("/v2/shop/blobs/{digest}"),
                    None => address.to_string(),
                };
                assert!(!kept.contains_key(&name) || name.contains("manifests"), "sent twice: {name}");
                kept.insert(name, body);
                (201, String::new(), "")
            };
            let length = text.len();
            let answer = format!(
                "HTTP/1.1 {status} x\r\n{extra}Content-Length: {length}\r\nConnection: close\r\n\r\n"
            );
            let mut stream = reader.into_inner();
            stream.write_all(answer.as_bytes()).unwrap();
            if method != "HEAD" {
                stream.write_all(text.as_bytes()).unwrap();
            }
        }
    });
    (host, seen)
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("marteko-registry-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn login(password: &str) -> Option<Login> {
    Some(Login { user: "bo".into(), password: password.into() })
}

#[test]
fn sends_every_piece_once() {
    let (host, seen) = registry();
    let to = Address::read(&format!("{host}/shop:1")).unwrap();
    let dir = folder("sends");

    // The second time, only the manifest goes.
    for _ in 0..2 {
        push_as(&small(), &to, &dir, &|| login("se\"cr\\et")).unwrap();
    }

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen["/v2/shop/manifests/1"], small().manifest.bytes);
    for blob in [small().layer, small().config] {
        let came = &seen[&format!("/v2/shop/blobs/{}", blob.digest)];
        assert_eq!(format!("sha256:{}", sha256(came)), blob.digest);
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "files stay behind");
}

#[test]
fn says_who_may_not() {
    let (host, seen) = registry();
    let to = Address::read(&format!("{host}/shop:1")).unwrap();
    let dir = folder("may-not");

    let wrong = push_as(&small(), &to, &dir, &|| login("wrong")).unwrap_err();
    let nobody = push_as(&small(), &to, &dir, &|| None).unwrap_err();

    assert!(wrong.contains("You may not send"), "{wrong}");
    assert!(nobody.contains("docker login"), "{nobody}");
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn addresses() {
    let read = |text: &str| Address::read(text);
    assert_eq!(read("shop.azurecr.io/a/shop:1.2").unwrap().full(), "shop.azurecr.io/a/shop:1.2");
    assert_eq!(read("localhost:5000/shop").unwrap().full(), "localhost:5000/shop:latest");
    assert_eq!(read("localhost:5000/shop").unwrap().root(), "http://localhost:5000");
    assert_eq!(read("localhost.evil.com/shop").unwrap().root(), "https://localhost.evil.com");
    assert_eq!(read("docker.io/bo/shop").unwrap().root(), "https://registry-1.docker.io");
    assert!(read("shop:1").unwrap_err().contains("address of a registry"));
    assert!(read("ghcr.io/Bo/shop").unwrap_err().contains("bo/shop"));
    assert!(read("ghcr.io/shop:").is_err());
    assert!(read("a@evil.com/shop").is_err());
}

#[test]
fn a_password_stays_home() {
    let to = Address::read("shop.azurecr.io/shop:1").unwrap();
    let line = Line { host: &to.host, dir: Path::new("."), proof: Proof::None };
    let asks = "Bearer realm=\"http://shop.azurecr.io/token\",service=\"x\"";
    assert!(prove(&line, asks, &to, login("x")).is_err_and(|e| e.contains("without HTTPS")));
    assert_ne!(origin("https://shop.azurecr.io.evil.com/x"), origin(&to.root()));
    assert_eq!(origin("https://shop.azurecr.io/v2/x?y=1"), origin(&to.root()));
}

#[test]
fn logins_of_docker() {
    let config = parse(
        r#"{"auths":{"ghcr.io":{"auth":"Ym86c2VjcmV0"},"shop.azurecr.io":{"auth":"eDo=","identitytoken":"long"}}}"#,
    )
    .unwrap();
    assert_eq!(in_config(&config, "ghcr.io"), login("secret"));
    let azure = in_config(&config, "shop.azurecr.io").unwrap();
    assert_eq!((azure.user.as_str(), azure.password.as_str()), (TOKEN_USER, "long"));
    assert_eq!(in_config(&config, "quay.io"), None);
}

#[test]
fn tools_of_the_clouds() {
    let args = |host| cloud_tool(host).map(|(user, _, args)| (user, args.join(" ")));
    assert!(args("shop.azurecr.io").unwrap().1.contains("--name shop "));
    let aws = args("123456789.dkr.ecr.eu-west-1.amazonaws.com").unwrap();
    assert_eq!(aws, ("AWS", "ecr get-login-password --region eu-west-1".to_string()));
    assert_eq!(args("europe-west1-docker.pkg.dev").unwrap().0, "oauth2accesstoken");
    assert_eq!(args("ghcr.io"), None);
}
