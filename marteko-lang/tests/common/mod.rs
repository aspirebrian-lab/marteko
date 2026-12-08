//! What the tests share: compiling, and running what comes out.

// Not every test uses all of it.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use marteko_lang::analysis::analyze;

pub fn files(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(n, s)| (n.to_string(), s.to_string()))
        .collect()
}

pub fn error_in(list: &[(&str, &str)]) -> String {
    let files = files(list);
    let Err(e) = marteko_lang::compile_files(&files) else {
        panic!("expected an error for:\n{}", files[0].1);
    };
    // An editor goes on after an error, and `marteko test` checks the same, but
    // all must show the same one.
    assert_eq!(analyze(files.clone()).error.as_ref(), Some(&e));
    assert_eq!(marteko_lang::compile_tests(&files).err().as_ref(), Some(&e));
    let text = format!("{} | {}", e.message, e.help.unwrap_or_default());
    assert!(!text.contains("__"), "an internal name is in: {text}");
    text
}

pub fn error(source: &str) -> String {
    error_in(&[("app.mko", source)])
}

/// Runs the tests of a program. Gives what they print, and the exit code.
pub fn run(name: &str, list: &[(&str, &str)]) -> (String, i32) {
    let files = files(list);
    assert_eq!(analyze(files.clone()).error, None);
    let compiled = marteko_lang::compile_tests(&files)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .expect("there are tests");
    // A normal run does not have them.
    let normal = marteko_lang::compile_files(&files).unwrap();
    assert!(!normal.contains("__test") && !normal.contains("__LINE"));

    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..").replace('\\', "/");
    let dir = std::env::temp_dir().join(format!("marteko-checks-test-{name}"));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/main.rs"), &compiled.rust).unwrap();
    let mut manifest = String::from(
        "[package]\nname = \"marteko-checks-test\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n[dependencies]\n",
    );
    if compiled.server || compiled.page {
        manifest.push_str(&format!("marteko = {{ path = '{root}/marteko' }}\n"));
    }
    if compiled.server {
        manifest.push_str(&format!("marteko-server = {{ path = '{root}/marteko-server', features = [\"database\"] }}\n"));
    }
    std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
    let out = Command::new("cargo")
        .args(["run", "--quiet", "--offline", "--manifest-path"])
        .arg(dir.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .output()
        .expect("cargo");
    let messages = String::from_utf8_lossy(&out.stderr);
    assert!(!messages.contains("warning") && !messages.contains("error"), "{messages}");
    let said = String::from_utf8(out.stdout).unwrap().replace('\r', "");
    (said, out.status.code().unwrap())
}

/// Stops the server, also when the test fails.
pub struct Running(Child, u16);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Running {
    /// Builds a server and starts it on a free port. Each test has its own name.
    pub fn start(name: &str, files: &[(String, String)]) -> Running {
        let exe = Running::build(name, files);
        // Every time a new database.
        let data = std::env::temp_dir().join(format!("marteko-server-test-{name}/data"));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).unwrap();
        Running::launch(&exe, &data)
    }

    /// The program of a server.
    pub fn build(name: &str, files: &[(String, String)]) -> PathBuf {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..").replace('\\', "/");
        assert_eq!(analyze(files.to_vec()).error, None);
        let compiled = marteko_lang::compile_app(files).unwrap_or_else(|e| panic!("{e:?}"));
        let outside = if compiled.outside { ", \"outside\"" } else { "" };
        let telemetry = if name == "log" { ", \"telemetry\"" } else { "" };
        let postgres = if compiled.postgres { ", \"postgres\"" } else { "" };
        let sql_server = if compiled.sqlserver { ", \"sqlserver\"" } else { "" };
        let mongodb = if compiled.mongodb { ", \"mongodb\"" } else { "" };
        let own = if compiled.own { ", \"own\"" } else { "" };
        let own_azure = if compiled.own_azure { ", \"own-azure\"" } else { "" };

        let dir = std::env::temp_dir().join(format!("marteko-server-test-{name}"));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), compiled.rust).unwrap();
        let manifest = format!(
            "[package]\nname = \"marteko-server-test\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n[dependencies]\nmarteko = {{ path = '{root}/marteko' }}\nmarteko-server = {{ path = '{root}/marteko-server', features = [\"database\"{outside}{telemetry}{postgres}{sql_server}{mongodb}{own}{own_azure}] }}\n"
        );
        std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        let built = Command::new("cargo")
            .args(["build", "--quiet", "--offline", "--manifest-path"])
            .arg(dir.join("Cargo.toml"))
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .output()
            .expect("cargo");
        let messages = String::from_utf8_lossy(&built.stderr);
        assert!(built.status.success(), "{messages}");
        assert!(!messages.contains("warning"), "{messages}");

        let exe = format!("target/debug/marteko-server-test{}", std::env::consts::EXE_SUFFIX);
        dir.join(exe)
    }

    /// Starts a server that keeps its database in `data`.
    pub fn launch(exe: &Path, data: &Path) -> Running {
        Running::launch_with(exe, data, &[])
    }

    /// The same, with more in its environment.
    pub fn launch_with(exe: &Path, data: &Path, outside: &[(&str, &str)]) -> Running {
        let mut child = Command::new(exe)
            .env("MARTEKO_ENV", "dev")
            .envs(outside.iter().copied())
            .env("MARTEKO_DATA", data)
            .env("PORT", "0")
            .env_remove("HOST")
            .env_remove("MARTEKO_DOCS")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        out.read_line(&mut line).unwrap();
        let port = line.trim().rsplit(':').next().unwrap().parse();
        // Keep reading, so the server can keep printing.
        std::thread::spawn(move || std::io::copy(&mut out, &mut std::io::sink()));
        Running(child, port.unwrap_or_else(|_| panic!("no port in {line:?}")))
    }

    pub fn listen(&self, path: &str) -> Live {
        self.listen_with(path, "")
    }

    pub fn listen_with(&self, path: &str, headers: &str) -> Live {
        let mut stream = TcpStream::connect(("127.0.0.1", self.1)).unwrap();
        stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        write!(stream, "GET {path} HTTP/1.1\r\nHost: x\r\n{headers}\r\n").unwrap();
        let mut live = Live(BufReader::new(stream));
        assert_eq!(live.line(), "HTTP/1.1 200 OK");
        while !live.line().is_empty() {}
        live
    }

    /// "status body"
    pub fn ask(&self, method: &str, path: &str, body: &str) -> String {
        self.ask_with("", method, path, body).0
    }

    /// The same with headers, and the cookie that comes back.
    pub fn ask_with(&self, headers: &str, method: &str, path: &str, body: &str) -> (String, Option<String>) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.1)).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        let cookie = head.lines().find_map(|l| l.strip_prefix("Set-Cookie: "));
        (format!("{} {body}", head.split(' ').nth(1).unwrap()), cookie.map(str::to_string))
    }
}

/// An open `answer listen`.
pub struct Live(BufReader<TcpStream>);

impl Live {
    pub fn line(&mut self) -> String {
        let mut line = String::new();
        self.0.read_line(&mut line).unwrap();
        line.trim_end().to_string()
    }

    /// The next news.
    pub fn next(&mut self) -> String {
        loop {
            if let Some(json) = self.line().strip_prefix("data: ") {
                return json.to_string();
            }
        }
    }
}
