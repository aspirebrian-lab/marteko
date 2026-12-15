//! `cargo run -p marteko-bench --release --bin marteko-bench-server`: measures a
//! server in Marteko against the same one in .NET.
//!
//! Both are built with full optimisation and get the same requests, over
//! connections that stay open. First it checks that they answer the same.
//! Measuring everything also makes the graphs in the README again. `graphs` behind it
//! only does that, with what was measured before. With `QUICK=1` it takes a minute or two, to
//! see whether something helps. On Linux, `CORES=2` gives each server only so many processors,
//! like a small container in the cloud.
//! On macOS the results go to `results-macos*.csv`, next to those of Windows and Linux.
//! `DATABASE=postgres`, `"sql server"` or `mongodb`, with an `ADDRESS` as .NET writes it, measures
//! the database tasks there. It makes the databases `bench_marteko` and `bench_dotnet` again.
//! `DATABASE=marteko` measures MartekoDB, against SQLite in .NET. `DATABASE="marteko server"` has
//! it as a server of its own, on this computer.

mod graphs;

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Barrier, OnceLock};
use std::time::{Duration, Instant};
use socket2::{Domain, Protocol, Socket, Type};

static NEXT_LOCAL_ADDRESS: AtomicUsize = AtomicUsize::new(2);

const WARM_UP: Duration = Duration::from_secs(3);
const MEASURE: Duration = Duration::from_secs(4);
/// Slow hosts can take longer than one measurement window to drain a request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const ROUNDS: usize = 3;
/// A finite set of fresh groups keeps every bulk update/delete request meaningful.
const BULK_REQUESTS_PER_VISITOR: usize = 5;
/// How many visitors ask at the same time.
const VISITORS: [usize; 6] = [1, 4, 16, 64, 256, 512];

fn quick() -> bool {
    std::env::var_os("QUICK").is_some()
}

const TASKS: [(&str, &str, &str, &str); 13] = [
    ("hello", "GET", "/hello", ""),
    ("log", "GET", "/log/3", ""),
    ("one item", "GET", "/items/50", ""),
    ("100 items", "GET", "/items", ""),
    ("send", "POST", "/items", r#"{"name":"pen","price":2.5}"#),
    ("db one", "GET", "/notes/5000", ""),
    ("db 20", "GET", "/shelves/7", ""),
    ("db match chain", "GET", "/db-match", ""),
    ("db store", "POST", "/notes", r#"{"shelf":0,"text":"a new note"}"#),
    ("db set below", "POST", "/db-set/{wanted}", ""),
    ("db remove below", "POST", "/db-remove/{wanted}", ""),
    ("far", "GET", "/far/50", ""),
    ("far slow", "GET", "/slow", ""),
];

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    // With names after it, only those: `marteko-bench-server db one`.
    let wanted: Vec<String> = std::env::args().skip(1).collect();
    let mut wanted = wanted.join(" ");
    let own = std::env::var("DATABASE").ok().filter(|kind| kind.starts_with("marteko"));
    let own = own.as_deref();
    let place = if own.is_some() { None } else { Elsewhere::find()? };
    let system = if cfg!(windows) {
        ""
    } else if cfg!(target_os = "macos") {
        "-macos"
    } else {
        "-linux"
    };
    let kind = own.or(place.as_ref().map(|p| p.kind.as_str()));
    let of = kind.map(|k| format!("-{}", k.replace(' ', "-"))).unwrap_or_default();
    let (results, pictures) = (here.join(format!("results{system}{of}.csv")), here.join("graphs"));
    if wanted == "graphs" {
        return graphs::draw(here, &pictures);
    }
    let all = wanted.is_empty();
    if all && kind.is_some() {
        wanted = "db".into();
    }
    everyone_gets_a_turn();
    let out = here.parent().unwrap().join("target/bench/server");
    println!("\n  Building both servers...");
    let marteko = build_marteko(here, &out.join("marteko"), kind)?;
    let dotnet = build_dotnet(here, &out.join("dotnet"), place.as_ref())?;
    // A new database every time.
    let data = out.join("data");
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    let mut first = Command::new(&marteko);
    let mut other = Command::new(marteko);
    first.env("PORT", "8191").env("MARTEKO_LOG", "warning").env("MARTEKO_LOG_FORMAT", "json");
    let mut second = Command::new(&dotnet);
    second.args(["--urls", "http://127.0.0.1:8192"]).env("DOTNET_ENVIRONMENT", "Production");
    if let Some(place) = &place {
        for name in DATABASES {
            build(place.tell(Command::new(&dotnet).arg("empty"), name))?;
        }
        // The other one does not use it, but cannot start without.
        for server in [&mut first, &mut other] {
            server.env("BenchData__address", place.address(DATABASES[0]));
        }
        place.tell(&mut second, DATABASES[1]);
    }
    let _database = match own {
        Some("marteko server") => {
            let (database, address) = start_martekodb(here, &data.join("martekodb"))?;
            for server in [&mut first, &mut other] {
                server.env("BenchData__address", &address);
            }
            Some(database)
        }
        _ => None,
    };
    // The one that both ask something, in its own folder.
    let far = data.join("far");
    std::fs::create_dir_all(&far).map_err(|e| e.to_string())?;
    let _far = Server::start(
        "far",
        other.env("PORT", "8193").env("MARTEKO_LOG", "warning").env_remove("MARTEKO_DATA").current_dir(&far),
        8193,
    )?;
    slow_server().map_err(|e| format!("port 8194: {e}"))?;
    let servers = [
        Server::start("Marteko", first.env_remove("MARTEKO_DATA").current_dir(&data), 8191)?,
        Server::start(".NET", second.current_dir(&data), 8192)?,
    ];
    for s in &servers {
        println!("  {:<6} starts in {:.0} ms, and uses {} then", s.name, ms(s.started), s.memory());
    }
    for s in &servers {
        let begin = Instant::now();
        // SQL Server can take longer than the ordinary 10-second request timeout
        // to insert the full fixture on a cold Linux container.
        let (status, body) = s.ask_with_timeout(&request("POST", "/fill", "{}"), Duration::from_secs(120))?;
        if status != 204 {
            return Err(format!("{} does not fill its database: {body}", s.name));
        }
        println!("  {:<6} loads the benchmark fixture in {:.0} ms", s.name, ms(begin.elapsed()));
    }
    if let Some(place) = &place {
        for name in DATABASES {
            build(place.tell(Command::new(&dotnet).arg("count"), name))?;
        }
    }
    let tasks = || TASKS.into_iter().filter(|(name, ..)| name.contains(&wanted));
    // Prove the two new queries change exactly their own three-note group.
    for s in &servers {
        let (status, _) = s.ask(&request("POST", "/db-set/1001", ""))?;
        if status != 200 {
            return Err(format!("{} cannot run the bulk set query: HTTP {status}", s.name));
        }
        for id in [10_001, 10_003] {
            let (status, body) = s.ask(&request("GET", &format!("/notes/{id}"), ""))?;
            if status != 200 || !body.contains("benchmark changed") {
                return Err(format!("{} bulk set missed note {id}: HTTP {status}, {body}", s.name));
            }
        }
        let (status, _) = s.ask(&request("POST", "/db-remove/1002", ""))?;
        if status != 200 {
            return Err(format!("{} cannot run the bulk remove query: HTTP {status}", s.name));
        }
        for id in [10_004, 10_006] {
            let (status, _) = s.ask(&request("GET", &format!("/notes/{id}"), ""))?;
            if status != 400 {
                return Err(format!("{} bulk remove left note {id}: HTTP {status}", s.name));
            }
        }
        let (status, _) = s.ask(&request("GET", "/notes/10007", ""))?;
        if status != 200 {
            return Err(format!("{} bulk remove reached outside its group", s.name));
        }
    }

    for (name, method, path, body) in tasks() {
        if path.contains("{wanted}") {
            continue;
        }
        let request = request(method, path, body);
        let answers: Vec<(u16, String)> =
            servers.iter().map(|s| s.ask(&request).map_err(|e| format!("{}, `{name}`: {e}", s.name))).collect::<Result<_, _>>()?;
        // A server gives out the ids before they are used, so some are never there.
        let skips = own == Some("marteko server") && method == "POST";
        if !(200..300).contains(&answers[0].0) || answers[0].0 != answers[1].0 || (answers[0] != answers[1] && !skips) {
            return Err(format!("`{name}` gives different answers: {answers:?}"));
        }
        if !path.contains("{wanted}") {
            for s in &servers {
                patient(s, name, &request, 64, if quick() { WARM_UP / 3 } else { WARM_UP }, 0)?;
            }
        }
    }

    // Each batch uses its own group ids. Set and delete therefore always touch
    // rows that have not already been consumed by warmup or an earlier round.
    let mut next_group = 1_003;
    for (name, method, path, body) in tasks().filter(|(_, _, path, _)| path.contains("{wanted}")) {
        let request = request(method, path, body);
        let group = next_group;
        for s in &servers {
            patient(s, name, &request, 64, if quick() { WARM_UP / 3 } else { WARM_UP }, group)?;
        }
        next_group += BULK_REQUESTS_PER_VISITOR * 64;
    }

    // At 512 the short database smoke run can saturate local sockets (HTTP 500)
    // before the full, retried benchmark does. Keep its default profile stable,
    // but let a focused workload opt into high concurrency for profiling.
    let quick_visitors: Vec<usize> = std::env::var("QUICK_VISITORS")
        .ok()
        .map(|value| value.split(',').filter_map(|n| n.parse().ok()).filter(|n| *n > 0).collect())
        .filter(|levels: &Vec<usize>| !levels.is_empty())
        .unwrap_or_else(|| vec![1, 64]);
    let (time, rounds, visitors) = if quick() {
        (Duration::from_secs(1), 2, quick_visitors.as_slice())
    } else {
        (MEASURE, ROUNDS, &VISITORS[..])
    };
    let time = quick().then(|| std::env::var("BENCH_MEASURE_SECONDS").ok()).flatten()
        .and_then(|seconds| seconds.parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map_or(time, Duration::from_secs);
    let mut rows = Vec::new();
    for &visitors in visitors {
        let first = rows.len();
        println!("\n  {visitors} at the same time");
        println!(
            "  {:<10} {:>12} {:>12} {:>8}   {:>22}   {:>22}   {:>12}",
            "task", "Marteko /s", ".NET /s", "Marteko", "Marteko 50% / 99% / max", ".NET 50% / 99% / max", "work"
        );
        for (name, method, path, body) in tasks() {
            let request = request(method, path, body);
            let mut best: [Option<Load>; 2] = [None, None];
            // In turns, so a busy moment of the computer hits both.
            for _ in 0..rounds {
                let group = next_group;
                for (s, best) in servers.iter().zip(&mut best) {
                    let before = s.worked();
                    let mut now = patient(s, name, &request, visitors, time, group)?;
                    now.work = (s.worked() - before).as_secs_f64() * 1e6 / now.count as f64;
                    if best.as_ref().is_none_or(|b| now.per_second > b.per_second) {
                        *best = Some(now);
                    }
                }
                if has_dynamic_group(&request) {
                    next_group += BULK_REQUESTS_PER_VISITOR * visitors;
                }
            }
            let [Some(marteko), Some(dotnet)] = best else {
                return Err("nothing was measured".into());
            };
            println!(
                "  {name:<10} {:>12.0} {:>12.0} {:>7.2}x   {:>22}   {:>22}   {:>5.0} / {:.0}",
                marteko.per_second,
                dotnet.per_second,
                marteko.per_second / dotnet.per_second,
                marteko.waits(),
                dotnet.waits(),
                marteko.work,
                dotnet.work
            );
            for (server, l) in [("Marteko", marteko), (".NET", dotnet)] {
                rows.push(graphs::Row {
                    task: name.into(),
                    visitors,
                    server: server.into(),
                    per_second: l.per_second,
                    waits: [l.half, l.most, l.longest],
                    memory: 0,
                });
            }
        }
        for s in &servers {
            let memory = s.memory();
            println!("  {:<6} uses {memory}", s.name);
            let megabytes = memory.split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0);
            rows[first..].iter_mut().filter(|r| r.server == s.name).for_each(|r| r.memory = megabytes);
        }
    }
    if all && !quick() {
        graphs::save(&results, &rows).map_err(|e| e.to_string())?;
        graphs::draw(here, &pictures)?;
    }
    println!("\n  The best of {rounds} rounds. The waiting time is in microseconds, and so is\n  the work: the processor time of Marteko / .NET for one request.\n");
    Ok(())
}

/// MartekoDB as a server, and its address with the key in it.
fn start_martekodb(here: &Path, data: &Path) -> Result<(Server, String), String> {
    let root = here.parent().unwrap();
    build(Command::new("cargo").args(["build", "--profile", "server", "-p", "martekodb"]).current_dir(root))?;
    let program = || {
        let mut command = Command::new(root.join("target/server").join(format!("martekodb{}", std::env::consts::EXE_SUFFIX)));
        command.env("MARTEKO_DATA", data).env("PORT", "8195").env("MARTEKO_LOG", "warning");
        command
    };
    std::fs::create_dir_all(data).map_err(|e| e.to_string())?;
    let out = program().args(["new", "key"]).output().map_err(|e| e.to_string())?;
    let out = String::from_utf8_lossy(&out.stdout).into_owned();
    let key = out.lines().find(|l| l.starts_with("mko_")).ok_or("MartekoDB gives no key")?;
    Ok((Server::start("MartekoDB", &mut program(), 8195)?, format!("http://key:{key}@127.0.0.1:8195")))
}

/// For Marteko and for .NET.
const DATABASES: [&str; 2] = ["bench_marteko", "bench_dotnet"];

/// Another database than SQLite.
struct Elsewhere {
    kind: String,
    address: String,
}

impl Elsewhere {
    fn find() -> Result<Option<Elsewhere>, String> {
        let Ok(kind) = std::env::var("DATABASE") else {
            return Ok(None);
        };
        if !["postgres", "sql server", "mongodb"].contains(&kind.as_str()) {
            return Err(format!("DATABASE is `{kind}`, and not `postgres`, `sql server` or `mongodb`"));
        }
        let address = std::env::var("ADDRESS").map_err(|_| "DATABASE also needs an ADDRESS")?;
        Ok(Some(Elsewhere { kind, address }))
    }

    fn address(&self, database: &str) -> String {
        // mongodb://me:password@server/shop?authSource=admin
        if self.kind == "mongodb" {
            let (before, query) = self.address.split_once('?').unwrap_or((&self.address, ""));
            let server = before.rsplit_once('/').filter(|(s, _)| !s.ends_with('/')).map_or(before, |(s, _)| s);
            return format!("{server}/{database}{}{query}", if query.is_empty() { "" } else { "?" });
        }
        if self.kind == "postgres" && self.address.contains("://") {
            let (base, query) = self.address.split_once('?').unwrap_or((&self.address, ""));
            let query = query.split('&').filter(|part| {
                let key = part.split('=').next().unwrap_or("").to_ascii_lowercase().replace("%20", "");
                !matches!(key.as_str(), "maxpoolsize" | "maximumpoolsize" | "maximum pool size")
            }).collect::<Vec<_>>();
            let suffix = if query.is_empty() { "".into() } else { format!("&{}", query.join("&")) };
            let server = base.rsplit_once('/').filter(|(server, _)| server.contains("://")).map_or(base, |(server, _)| server);
            return format!("{server}/{database}?maxpoolsize=100{suffix}");
        }
        let parts = self.address.split(';').filter(|p| !p.trim().to_ascii_lowercase().starts_with("database"));
        let parts = parts.filter(|p| {
            let key = p.split('=').next().unwrap_or("").trim().to_ascii_lowercase().replace([' ', '_'], "");
            !matches!(key.as_str(), "maxpoolsize" | "maximumpoolsize")
        });
        let pool = if self.kind == "postgres" { "Maximum Pool Size=100" } else { "Max Pool Size=100" };
        parts.chain([format!("Database={database}").as_str(), pool]).collect::<Vec<_>>().join(";")
    }

    /// For .NET.
    fn tell<'a>(&self, command: &'a mut Command, database: &str) -> &'a mut Command {
        command.env("BENCH_DATABASE", &self.kind).env("BENCH_ADDRESS", self.address(database))
    }
}

/// Windows lets a thread that just woke up go first, so a few visitors would do
/// all the asking while others wait. See the same function in `marteko-server`.
fn everyone_gets_a_turn() {
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
            fn SetProcessPriorityBoost(process: *mut std::ffi::c_void, disable: i32) -> i32;
        }
        // Safe: it only changes a setting of this program.
        unsafe { SetProcessPriorityBoost(GetCurrentProcess(), 1) };
    }
}

/// Another server, which takes 50 ms for an item.
fn slow_server() -> std::io::Result<()> {
    const ITEM: &str = r#"{"id":50,"name":"item 50","price":2.5,"sold":false}"#;
    let listener = TcpListener::bind(("127.0.0.1", 8194))?;
    // Rust asks macOS for a waiting row of 128, and .NET opens more connections than that at
    // once with 512 visitors. Ask again for more; `kern.ipc.somaxconn` still caps it.
    #[cfg(target_os = "macos")]
    let listener: TcpListener = {
        let socket = Socket::from(listener);
        socket.listen(4096)?;
        socket.into()
    };
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{ITEM}",
        ITEM.len()
    );
    let talk = move |mut stream: TcpStream| -> std::io::Result<()> {
        stream.set_nodelay(true)?;
        let mut seen = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let n = stream.read(&mut buffer)?;
            if n == 0 {
                return Ok(());
            }
            seen.extend_from_slice(&buffer[..n]);
            if seen.ends_with(b"\r\n\r\n") {
                seen.clear();
                std::thread::sleep(Duration::from_millis(50));
                stream.write_all(reply.as_bytes())?;
            }
        }
    };
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let talk = talk.clone();
            std::thread::spawn(move || talk(stream));
        }
    });
    Ok(())
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn build(command: &mut Command) -> Result<(), String> {
    let out = command.output().map_err(|e| format!("{command:?}: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let text = [out.stdout, out.stderr].concat();
    Err(String::from_utf8_lossy(&text).into_owned())
}

fn build_marteko(here: &Path, dir: &Path, kind: Option<&str>) -> Result<std::path::PathBuf, String> {
    let read = |name: &str| {
        let text = std::fs::read_to_string(here.join("server").join(name));
        text.map(|t| (name.to_string(), t)).map_err(|e| format!("{name}: {e}"))
    };
    let mut files = vec![read("server.mko")?, read("items.mko")?, read("shop.mko")?];
    let mut more = "";
    if let Some(kind) = kind {
        let place = if kind == "marteko server" { "marteko secret \"bench\"" } else { kind };
        files.push(("app.settings".into(), format!("database BenchData = {place}\n")));
        more = match kind {
            "marteko" => ", \"own\"",
            "marteko server" => ", \"own-far\", \"secrets\"",
            "postgres" => ", \"postgres\"",
            "mongodb" => ", \"mongodb\"",
            _ => ", \"sqlserver\"",
        };
    }
    let rust = marteko_lang::compile_files(&files).map_err(|e| format!("{e:?}"))?;
    let root = here.parent().unwrap().display();
    let manifest = format!(
        "[package]\nname = \"bench-server\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n\
         [dependencies]\nmarteko = {{ path = '{root}/marteko' }}\nmarteko-server = {{ path = '{root}/marteko-server', features = [\"database\", \"outside\"{more}] }}\n\
         [profile.release]\nopt-level = 3\nlto = true\ncodegen-units = 1\n"
    );
    let write = |path: &str, text: String| std::fs::write(dir.join(path), text).map_err(|e| e.to_string());
    std::fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
    write("src/main.rs", rust)?;
    write("Cargo.toml", manifest)?;
    build(
        Command::new("cargo")
            .args(["build", "--release", "--offline", "--manifest-path"])
            .arg(dir.join("Cargo.toml"))
            .env("CARGO_TARGET_DIR", dir.join("target")),
    )?;
    Ok(dir.join(format!("target/release/bench-server{}", std::env::consts::EXE_SUFFIX)))
}

fn build_dotnet(here: &Path, dir: &Path, place: Option<&Elsewhere>) -> Result<std::path::PathBuf, String> {
    // A copy, so `bin` and `obj` stay out of the repository.
    let source = dir.join("source");
    std::fs::create_dir_all(&source).map_err(|e| e.to_string())?;
    for file in ["Bench.csproj", "Program.cs", "Mongo.cs"] {
        std::fs::copy(here.join("server/dotnet").join(file), source.join(file))
            .map_err(|e| e.to_string())?;
    }
    build(
        Command::new("dotnet")
            .env("BENCH_DATABASE", place.map_or("sqlite", |p| &p.kind))
            .args(["publish", "-c", "Release", "--nologo", "-o"])
            .arg(dir.join("app"))
            .arg(source.join("Bench.csproj")),
    )?;
    Ok(dir.join(format!("app/Bench{}", std::env::consts::EXE_SUFFIX)))
}

/// A server that runs; it stops when this is dropped.
struct Server {
    name: &'static str,
    child: Child,
    port: u16,
    started: Duration,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start(name: &'static str, command: &mut Command, port: u16) -> Result<Server, String> {
        let mut few;
        let command = match std::env::var("CORES").ok().and_then(|n| n.parse::<usize>().ok()) {
            Some(_) if cfg!(target_os = "macos") => {
                return Err("CORES needs `taskset`, which only Linux has".into());
            }
            Some(cores) if name != "far" => {
                few = Command::new("taskset");
                few.arg("-c").arg(format!("0-{}", cores - 1)).arg(command.get_program()).args(command.get_args());
                for (name, value) in command.get_envs() {
                    match value {
                        Some(value) => few.env(name, value),
                        None => few.env_remove(name),
                    };
                }
                few.current_dir(command.get_current_dir().expect("it has one"));
                &mut few
            }
            _ => command,
        };
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Err(format!("port {port} is in use already"));
        }
        let begin = Instant::now();
        let child = command
            // Keep the child server's diagnostics with the benchmark log. A
            // database error otherwise looks only like an opaque HTTP 500.
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("{name} does not start: {e}"))?;
        let mut server = Server { name, child, port, started: Duration::ZERO };
        let hello = request("GET", if name == "MartekoDB" { "/health" } else { "/hello" }, "");
        // Windows needs half a second to say that nobody listens: do not wait for it.
        let at = SocketAddr::from(([127, 0, 0, 1], port));
        let open = || TcpStream::connect_timeout(&at, Duration::from_millis(5)).is_ok();
        while !open() || !server.ask(&hello).is_ok_and(|(status, _)| status == 200) {
            if begin.elapsed() > Duration::from_secs(20) {
                return Err(format!("{name} does not answer"));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        server.started = begin.elapsed();
        Ok(server)
    }

    /// The status and the body.
    fn ask(&self, request: &[u8]) -> Result<(u16, String), String> {
        self.ask_with_timeout(request, Duration::from_secs(10))
    }

    fn ask_with_timeout(&self, request: &[u8], timeout: Duration) -> Result<(u16, String), String> {
        let mut visitor = Visitor::connect(self.port, timeout)?;
        visitor.ask(request)?;
        let text = String::from_utf8_lossy(&visitor.buffer[..visitor.filled]).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        // .NET sends a list in pieces, each with its length in front.
        let body = if chunked(head) {
            body.split("\r\n").skip(1).step_by(2).collect()
        } else {
            body.to_string()
        };
        Ok((status, body))
    }

    /// The processor time it used until now.
    fn worked(&self) -> Duration {
        #[cfg(windows)]
        {
            use std::ffi::c_void;
            use std::os::windows::io::AsRawHandle;
            unsafe extern "system" {
                fn GetProcessTimes(process: *mut c_void, start: *mut u64, end: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
            }
            let [mut start, mut end, mut kernel, mut user] = [0; 4];
            // SAFETY: the process is ours, and a FILETIME is as large as a u64.
            unsafe { GetProcessTimes(self.child.as_raw_handle().cast(), &mut start, &mut end, &mut kernel, &mut user) };
            Duration::from_nanos((kernel + user) * 100)
        }
        #[cfg(target_os = "macos")]
        {
            // macOS has no `/proc`: `ps` gives the processor time as [[dd-]hh:]mm:ss.ss.
            let out = Command::new("ps").args(["-o", "time=", "-p", &self.child.id().to_string()]).output();
            let text = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
            let (days, clock) = text.split_once('-').unwrap_or(("0", &text));
            let seconds = clock.split(':').fold(0.0, |total, part| total * 60.0 + part.parse::<f64>().unwrap_or(0.0));
            Duration::from_secs_f64(days.parse::<f64>().unwrap_or(0.0) * 86_400.0 + seconds)
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            // In steps of 10 ms, after the name between ( and ).
            let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.child.id())).unwrap_or_default();
            let after = stat.rsplit(')').next().unwrap_or_default();
            let steps = after.split_whitespace().skip(11).take(2).filter_map(|n| n.parse::<u64>().ok());
            Duration::from_millis(steps.sum::<u64>() * 10)
        }
    }

    /// The memory it uses now.
    fn memory(&self) -> String {
        let pid = self.child.id();
        let kilobytes: Option<u64> = if cfg!(windows) {
            let out = Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
                .output();
            out.ok().and_then(|o| {
                let text = String::from_utf8_lossy(&o.stdout).into_owned();
                let last = text.trim().rsplit("\",\"").next()?.to_string();
                last.chars().filter(char::is_ascii_digit).collect::<String>().parse().ok()
            })
        } else if cfg!(target_os = "macos") {
            // The resident memory, in kilobytes.
            let out = Command::new("ps").args(["-o", "rss=", "-p", &pid.to_string()]).output();
            out.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        } else {
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
            let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:"));
            line.and_then(|l| l.trim().trim_end_matches(" kB").parse().ok())
        };
        match kilobytes {
            Some(k) => format!("{:.0} MB of memory", k as f64 / 1024.0),
            None => "an unknown amount of memory".into(),
        }
    }
}

fn request(method: &str, path: &str, body: &str) -> Vec<u8> {
    let mut text = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n");
    if !body.is_empty() {
        text += &format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len());
    }
    (text + "\r\n" + body).into_bytes()
}

fn has_dynamic_group(request: &[u8]) -> bool {
    request.windows(b"{wanted}".len()).any(|part| part == b"{wanted}")
}

fn request_for_group(template: &[u8], group: usize) -> Vec<u8> {
    String::from_utf8_lossy(template).replace("{wanted}", &group.to_string()).into_bytes()
}

fn chunked(head: &str) -> bool {
    head.to_ascii_lowercase().contains("transfer-encoding: chunked")
}

/// One connection that stays open.
struct Visitor {
    stream: TcpStream,
    buffer: Vec<u8>,
    filled: usize,
}

impl Visitor {
    fn connect(port: u16, timeout: Duration) -> Result<Visitor, String> {
        Self::connect_from(port, timeout, 0)
    }

    fn connect_from(port: u16, timeout: Duration, _visitor_id: usize) -> Result<Visitor, String> {
        let at = SocketAddr::from(([127, 0, 0, 1], port));
        // Spread local connections over the loopback /8. Windows can retain
        // thousands of closed connections in TIME_WAIT across workloads; a
        // unique source address keeps those tuples from exhausting one port pool.
        let address = NEXT_LOCAL_ADDRESS.fetch_add(1, Ordering::Relaxed) % 0x00ff_fffe + 2;
        let source = if cfg!(target_os = "macos") {
            // macOS only has 127.0.0.1 on loopback: other 127.x addresses cannot be bound.
            SocketAddr::from(([127, 0, 0, 1], 0))
        } else {
            SocketAddr::from(([127, (address >> 16) as u8, (address >> 8) as u8, address as u8], 0))
        };
        let socket = (0..50)
            .find_map(|_| {
                let socket = match Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)) {
                    Ok(socket) => socket,
                    Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::AddrInUse) => {
                        std::thread::sleep(Duration::from_millis(10));
                        return None;
                    }
                    Err(error) => return Some(Err(error)),
                };
                match socket.bind(&source.into()).and_then(|_| socket.connect(&at.into())) {
                    Ok(()) => Some(Ok(socket)),
                    // On macOS every visitor shares one source address, so its ports can run out
                    // for a moment: then connect says AddrNotAvailable, and a closed port comes back.
                    Err(error)
                        if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::AddrInUse)
                            || (cfg!(target_os = "macos") && error.kind() == ErrorKind::AddrNotAvailable) =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                        None
                    }
                    Err(error) => Some(Err(error)),
                }
            })
            .unwrap_or_else(|| Err(std::io::Error::new(ErrorKind::WouldBlock, "temporary local socket exhaustion after 50 attempts")))
            .map_err(|error| format!("connecting from {source} to {at}: {error}"))?;
        let stream: TcpStream = socket.into();
        stream.set_nodelay(true).map_err(|e| e.to_string())?;
        stream.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
        Ok(Visitor { stream, buffer: vec![0; 64 * 1024], filled: 0 })
    }

    /// Sends a request and waits for the whole answer, which is then in `buffer`.
    fn ask(&mut self, request: &[u8]) -> Result<u16, String> {
        self.stream.write_all(request).map_err(|e| format!("writing request: {e}"))?;
        self.filled = 0;
        let mut end = None;
        let mut status = 0;
        loop {
            let n = self.stream.read(&mut self.buffer[self.filled..]).map_err(|e| format!("reading response: {e}"))?;
            if n == 0 {
                return Err("the server closed the connection".into());
            }
            self.filled += n;
            let now = &self.buffer[..self.filled];
            if end.is_none()
                && let Some(at) = now.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let head = String::from_utf8_lossy(&now[..at]).to_ascii_lowercase();
                status = head.lines().next().and_then(|line| line.split_whitespace().nth(1)).and_then(|code| code.parse().ok()).unwrap_or(0);
                let length = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|l| l.trim().parse::<usize>().ok());
                let length = length.or(head.starts_with("http/1.1 204").then_some(0));
                end = Some(length.map(|l| at + 4 + l));
            }
            match end {
                Some(Some(end)) if self.filled >= end => return Ok(status),
                Some(None) if now.ends_with(b"0\r\n\r\n") => return Ok(status),
                _ => {}
            }
        }
    }
}

struct Load {
    per_second: f64,
    count: usize,
    /// Half of the visitors waited less than this, in microseconds.
    half: u32,
    /// And 99% less than this.
    most: u32,
    longest: u32,
    /// Processor time of the server for one request, in microseconds.
    work: f64,
}

impl Load {
    fn waits(&self) -> String {
        format!("{} / {} / {}", self.half, self.most, self.longest)
    }
}

/// Windows sometimes has no room for more connections, and .NET sometimes gives an error while
/// it warms up. That says so, and tries again: everything takes hours.
fn patient(s: &Server, name: &str, request: &[u8], visitors: usize, time: Duration, group: usize) -> Result<Load, String> {
    // A failed bulk query may already have consumed ids. Do not retry it against
    // the same rows; fail the run so it can start with a fresh database.
    if has_dynamic_group(request) {
        return load(s.port, request, visitors, time, group).map_err(|e| format!("{}, `{name}`: {e}", s.name));
    }
    for _ in 0..3 {
        match load(s.port, request, visitors, time, group) {
            Ok(load) => return Ok(load),
            Err(e) => println!("  {}, `{name}`: {}; once more, in 2 minutes", s.name, e.lines().next().unwrap_or_default()),
        }
        // Let diagnostic and partial reruns recover quickly. The wait is
        // outside the measured interval and defaults to the old two minutes.
        let retry = std::env::var("BENCH_RETRY_DELAY_SECONDS")
            .ok()
            .and_then(|seconds| seconds.parse().ok())
            .unwrap_or(120);
        std::thread::sleep(Duration::from_secs(retry));
    }
    load(s.port, request, visitors, time, group).map_err(|e| format!("{}, `{name}`: {e}", s.name))
}

/// Everyone asks, waits for the answer, and asks again, until the time is up.
fn load(port: u16, request: &[u8], visitors: usize, time: Duration, group: usize) -> Result<Load, String> {
    let finite = has_dynamic_group(request);
    let ready = Barrier::new(visitors);
    // One clock for everyone. With a clock each, a visitor who has to wait for
    // its first turn would count as if it was there from the start.
    let clock = OnceLock::new();
    let results: Vec<Result<(Vec<u32>, Duration), String>> = std::thread::scope(|s| {
        let all: Vec<_> = (0..visitors)
            .map(|visitor_id| {
                let ready = &ready;
                let clock = &clock;
                let start_group = group + visitor_id * BULK_REQUESTS_PER_VISITOR;
                s.spawn(move || {
                    let visitor = Visitor::connect_from(port, REQUEST_TIMEOUT, visitor_id);
                    ready.wait();
                    let mut visitor = visitor?;
                    let mut waits = Vec::with_capacity(1 << 16);
                    let begin: &Instant = clock.get_or_init(Instant::now);
                    // It only waits for the server from its own first turn.
                    let mut before = begin.elapsed();
                    if finite {
                        for offset in 0..BULK_REQUESTS_PER_VISITOR {
                            let next = request_for_group(request, start_group + offset);
                            let status = visitor.ask(&next)?;
                            if !(200..300).contains(&status) {
                                return Err(format!("not a good answer: HTTP {status}"));
                            }
                            let now = begin.elapsed();
                            waits.push((now - before).as_micros() as u32);
                            before = now;
                        }
                        return Ok((waits, begin.elapsed()));
                    }
                    loop {
                        let status = visitor.ask(request)?;
                        if !(200..300).contains(&status) {
                            return Err(format!("not a good answer: HTTP {status}"));
                        }
                        let now = begin.elapsed();
                        waits.push((now - before).as_micros() as u32);
                        // An answer after the end tells how long this one
                        // waited, but it does not count for the speed.
                        if now >= time {
                            return Ok((waits, now));
                        }
                        before = now;
                    }
                })
            })
            .collect();
        all.into_iter().map(|t| t.join().expect("a visitor")).collect()
    });
    let mut waits = Vec::new();
    let mut elapsed = Duration::ZERO;
    for result in results {
        let (samples, duration) = result?;
        waits.extend(samples);
        elapsed = elapsed.max(duration);
    }
    let in_time = if finite { waits.len() } else { waits.len() - visitors };
    let duration = if finite { elapsed.as_secs_f64() } else { time.as_secs_f64() };
    waits.sort_unstable();
    let at = |part: f64| waits[((waits.len() - 1) as f64 * part) as usize];
    Ok(Load {
        per_second: in_time as f64 / duration,
        half: at(0.5),
        most: at(0.99),
        longest: at(1.0),
        count: waits.len(),
        work: 0.0,
    })
}
