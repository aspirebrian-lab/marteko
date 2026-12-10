//! Where a database is: `postgres://me:password@shop.postgres.database.azure.com/shop`, or
//! `Server=tcp:shop.database.windows.net,1433;Database=shop;User ID=me;Password=...`, as
//! Azure and others write it.
use crate::http::decode;

/// What `app.settings` says about the database, for this environment.
pub enum Place {
    /// A file, with SQLite.
    Sqlite,
    Postgres(String),
    SqlServer(String),
    MongoDb(String),
    /// MartekoDB, in a folder on this computer: how much memory it can use, in megabytes.
    Marteko(Option<usize>),
    /// The same, in Azure Blob Storage.
    MartekoAzure(String, Option<usize>),
    /// The same, as a server.
    MartekoFar(String),
}

/// The password stays out of what is printed.
#[derive(Clone, PartialEq)]
pub(crate) struct Address {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: String,
    pub safety: Safety,
    /// How many connections there can be.
    pub most: usize,
    /// Only MongoDB has these: servers that do the same work, and where its names are.
    pub others: Vec<(String, u16)>,
    pub login_at: String,
    /// DNS knows the servers.
    pub behind_dns: bool,
}

/// Can someone on the way read along?
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Safety {
    Off,
    /// Nobody can read along, but nobody checks who the other side is.
    Unchecked,
    Checked,
}

/// Databases far away do not like many more.
#[cfg(any(feature = "postgres", feature = "sqlserver", test))]
const MOST: usize = 30;

impl Address {
    /// Never says what is in the text: there is a password in it.
    #[cfg(any(feature = "postgres", feature = "sqlserver", test))]
    pub fn read(text: &str, port: u16) -> Result<Address, String> {
        let text = text.trim();
        let values = match text.split_once("://") {
            Some((_, rest)) => from_url(rest)?,
            None => from_names(text, if text.contains(';') { ';' } else { ' ' })?,
        };
        let find = |names: &[&str]| {
            values.iter().find(|(n, _)| names.contains(&n.as_str())).map(|(_, v)| v.trim()).filter(|v| !v.is_empty())
        };
        let needed = |names: &[&str], what: &str| {
            find(names).map(String::from).ok_or_else(|| format!("its address does not say {what}"))
        };
        for name in ["integratedsecurity", "trustedconnection", "authentication"] {
            if find(&[name]).is_some_and(|v| !is_no(v) && !v.eq_ignore_ascii_case("sqlpassword")) {
                return Err("its address asks for a login with Windows or Microsoft Entra. Marteko logs in with a name and a password, for now".into());
            }
        }
        // `tcp:shop.database.windows.net,1433`
        let server = needed(&["host", "server", "datasource", "address", "addr", "networkaddress"], "where the server is")?;
        let server = server.strip_prefix("tcp:").unwrap_or(&server);
        let (host, own_port) = match server.rsplit_once(',') {
            Some((host, port)) => (host.trim(), Some(port.trim())),
            None => (server, None),
        };
        if host.contains(['\\', '/']) {
            return Err("Marteko needs the name and the port of the server, like localhost,1433".into());
        }
        let host = if matches!(host, "." | "(local)") { "localhost" } else { host };
        let port = match own_port.or_else(|| find(&["port"])) {
            Some(text) => text.parse().map_err(|_| "the port in its address is not a number".to_string())?,
            None => port,
        };
        Ok(Address {
            user: needed(&["username", "userid", "user", "uid"], "who logs in")?,
            password: values.iter().find(|(n, _)| n == "password" || n == "pwd").map_or(String::new(), |(_, v)| v.clone()),
            database: needed(&["database", "initialcatalog", "dbname", "db"], "which database it is")?,
            safety: safety(host, &find)?,
            most: match find(&["maxpoolsize", "maximumpoolsize"]) {
                Some(n) => n.parse().ok().filter(|n| *n > 0).ok_or("`Max Pool Size` in its address is not a number above 0")?,
                None => MOST,
            },
            host: host.to_string(),
            port,
            others: Vec::new(),
            login_at: String::new(),
            behind_dns: false,
        })
    }

    /// `mongodb://me:password@a:27017,b:27017/shop?replicaSet=x`, or `mongodb+srv://...`.
    /// On your own computer it can be without a name and password.
    #[cfg(feature = "mongodb")]
    pub fn mongo(text: &str) -> Result<Address, String> {
        const HOW: &str = "its address is not right: it looks like mongodb://me:password@server/shop";
        let (behind_dns, rest) = match text.trim().split_once("://") {
            Some(("mongodb", rest)) => (false, rest),
            Some(("mongodb+srv", rest)) => (true, rest),
            _ => return Err(HOW.into()),
        };
        // The other servers come after a comma.
        let (before, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (login, place) = before.rsplit_once('@').map_or(("", before), |(l, p)| (l, p));
        let (servers, database) = place.split_once('/').unwrap_or((place, ""));
        let mut hosts = Vec::new();
        for server in servers.split(',') {
            let found = from_url(server)?;
            let part = |name: &str| found.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
            let port = part("port").map_or(Ok(27017), str::parse).map_err(|_| "the port in its address is not a number")?;
            hosts.push((part("host").ok_or(HOW)?.to_string(), port));
        }
        let values = from_url(&format!("{login}@x/{database}?{query}"))?;
        let find = |name: &str| values.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty());
        if find("authmechanism").is_some_and(|m| !m.starts_with("SCRAM-")) {
            return Err("its address asks for another login than with a name and a password, and Marteko cannot do that yet".into());
        }
        let database = find("database").ok_or("its address does not say which database it is: put its name behind the server, like mongodb://server/shop")?;
        let yes = |name: &str| find(name).map(|v| !is_no(v));
        let home = hosts.iter().all(|(host, _)| is_home(host));
        let trusts = ["tlsinsecure", "tlsallowinvalidcertificates"].iter().any(|n| yes(n) == Some(true));
        let safety = match yes("tls").or_else(|| yes("ssl")) {
            Some(false) => Safety::Off,
            None if home => Safety::Off,
            _ if trusts => Safety::Unchecked,
            _ => Safety::Checked,
        };
        let (host, port) = hosts.remove(0);
        Ok(Address {
            host,
            port,
            user: find("user").unwrap_or_default().into(),
            password: find("password").unwrap_or_default().into(),
            database: database.into(),
            safety,
            most: match find("maxpoolsize") {
                Some(n) => n.parse().ok().filter(|n| *n > 0).ok_or("`maxPoolSize` in its address is not a number above 0")?,
                // A connection costs it little, and storing means waiting for the disk.
                None => 100,
            },
            others: hosts,
            // Atlas keeps all names in `admin`.
            login_at: find("authsource").unwrap_or(if behind_dns { "admin" } else { database }).into(),
            behind_dns,
        })
    }
}

fn is_no(value: &str) -> bool {
    ["false", "no", "optional", "0"].iter().any(|n| value.eq_ignore_ascii_case(n))
}

/// Does it stay on this computer?
pub(crate) fn is_home(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Without a word about it, only what stays on this computer is not safe.
#[cfg(any(feature = "postgres", feature = "sqlserver", test))]
fn safety<'a>(host: &str, find: &dyn Fn(&[&str]) -> Option<&'a str>) -> Result<Safety, String> {
    let trusts = find(&["trustservercertificate"]).is_some_and(|v| !is_no(v));
    let checked = if trusts { Safety::Unchecked } else { Safety::Checked };
    let home = is_home(host);
    if let Some(mode) = find(&["sslmode"]) {
        return match mode.to_ascii_lowercase().replace('-', "").as_str() {
            "disable" => Ok(Safety::Off),
            "noverify" => Ok(Safety::Unchecked),
            "require" | "verifyca" | "verifyfull" => Ok(checked),
            // "When it can" is not safe: someone on the way can say that it cannot.
            "allow" | "prefer" => Ok(if home { Safety::Off } else { checked }),
            _ => Err("sslmode in its address can be require, no-verify or disable".into()),
        };
    }
    Ok(match find(&["encrypt"]) {
        Some(v) if is_no(v) => Safety::Off,
        Some(_) => checked,
        None if home => Safety::Off,
        None => checked,
    })
}

/// A name without spaces and capitals: `User ID` and `user_id` are the same.
fn plain(name: &str) -> String {
    name.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase()
}

/// `me:password@server:5432/shop?sslmode=require`
fn from_url(rest: &str) -> Result<Vec<(String, String)>, String> {
    let open = |text: &str| decode(text, false).ok_or_else(|| "its address is not valid UTF-8".to_string());
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    // A password can have a `/` in it, when nobody wrote %2F.
    let (login, place) = rest.rsplit_once('@').unwrap_or(("", rest));
    let (server, database) = place.split_once('/').unwrap_or((place, ""));
    let (user, password) = login.split_once(':').unwrap_or((login, ""));
    let (host, port) = match server.strip_prefix('[').and_then(|s| s.split_once(']')) {
        Some((v6, port)) => (v6, port.strip_prefix(':').unwrap_or("")),
        None => server.split_once(':').unwrap_or((server, "")),
    };
    let parts = [("host", host), ("port", port), ("user", user), ("password", password), ("database", database)];
    let mut out: Vec<(String, String)> = Vec::new();
    for (name, value) in parts {
        if !value.is_empty() {
            out.push((name.into(), open(value)?));
        }
    }
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        out.push((plain(&open(name)?), open(value)?));
    }
    Ok(out)
}

/// `Host=server;Username=me;Password="a;b"`, or with spaces in between.
#[cfg(any(feature = "postgres", feature = "sqlserver", test))]
fn from_names(text: &str, between: char) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    let mut rest = text.trim_start_matches([between, ' ']);
    while !rest.is_empty() {
        let (name, after) = rest.split_once('=').ok_or("its address is not right: every part has a name and a `=`")?;
        let after = after.trim_start();
        let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
        let (value, left) = match quote {
            Some(quote) => {
                // Two of them are one in the text.
                let (mut value, mut chars) = (String::new(), after[1..].chars());
                loop {
                    match chars.next() {
                        None => return Err("its address is not right: a quote does not end".into()),
                        Some(c) if c == quote => {
                            if !chars.as_str().starts_with(quote) {
                                break;
                            }
                            chars.next();
                            value.push(c);
                        }
                        Some(c) => value.push(c),
                    }
                }
                (value, chars.as_str())
            }
            None => {
                let (value, left) = after.split_once(between).unwrap_or((after, ""));
                (value.trim_end().to_string(), left)
            }
        };
        out.push((plain(name), value));
        rest = left.trim_start_matches([between, ' ']);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Address {
        Address::read(text, 5432).unwrap_or_else(|e| panic!("{e}"))
    }

    fn address(host: &str, port: u16, password: &str, safety: Safety) -> Address {
        let (user, database) = ("me".into(), "shop".into());
        Address {
            host: host.into(),
            port,
            user,
            password: password.into(),
            database,
            safety,
            most: MOST,
            others: Vec::new(),
            login_at: String::new(),
            behind_dns: false,
        }
    }

    fn assert_same(text: &str, expected: &Address) {
        // Not `assert_eq!`: there is a password in it.
        assert!(read(text) == *expected, "{text}");
    }

    #[test]
    fn every_way_to_write_it() {
        let far = address("db.shop.com", 5432, "a b@c", Safety::Checked);
        assert_same("postgres://me:a%20b%40c@db.shop.com/shop", &far);
        assert_same("postgresql://me:a%20b@c@db.shop.com:5432/shop?sslmode=require&x=1", &far);
        assert_same("Host=db.shop.com;Username=me;Password=a b@c;Database=shop;Ssl Mode=Require", &far);
        assert_same("host=db.shop.com user=me password='a b@c' dbname=shop", &far);

        let sql = address("shop.database.windows.net", 1433, "a;\"b=", Safety::Checked);
        assert_same("Server=tcp:shop.database.windows.net,1433;Initial Catalog=shop;Persist Security Info=False;User ID=me;Password=\"a;\"\"b=\";MultipleActiveResultSets=False;Encrypt=True;TrustServerCertificate=False;Connection Timeout=30;", &sql);

        assert_same("postgres://me@localhost/shop", &address("localhost", 5432, "", Safety::Off));
        assert_same("postgres://me@[::1]:99/shop?sslmode=no-verify", &address("::1", 99, "", Safety::Unchecked));
        assert_same("postgres://me@db/shop?sslmode=disable", &address("db", 5432, "", Safety::Off));
        assert_same("Server=.;Database=shop;Uid=me;Encrypt=yes;Trust Server Certificate=true", &address("localhost", 5432, "", Safety::Unchecked));
        assert_eq!(read("postgres://me@localhost/shop?max_pool_size=5").most, 5);
    }

    #[cfg(feature = "mongodb")]
    #[test]
    fn the_address_of_mongodb() {
        let read = |text: &str| Address::mongo(text).unwrap_or_else(|e| panic!("{e}"));
        let wrong = |text: &str| Address::mongo(text).err().unwrap_or_default();

        let three = read("mongodb://me:a%40b@a.com:1,b.com,[::1]:3/shop?replicaSet=x&authSource=admin&tls=true");
        assert!(three.others == [("b.com".to_string(), 27017), ("::1".to_string(), 3)]);
        assert!(three == Address { others: three.others.clone(), login_at: "admin".into(), most: 100, ..address("a.com", 1, "a@b", Safety::Checked) });
        let atlas = read("mongodb+srv://me:x@shop.abc.mongodb.net/shop?retryWrites=true&w=majority");
        assert!(atlas.behind_dns && atlas.login_at == "admin" && atlas.safety == Safety::Checked && atlas.host == "shop.abc.mongodb.net");
        let home = read("mongodb://localhost/shop");
        assert!(home.user.is_empty() && home.port == 27017 && home.safety == Safety::Off && home.login_at == "shop");
        assert!(read("mongodb://mongo/shop").safety == Safety::Checked && read("mongodb://mongo/shop?tls=false").safety == Safety::Off);

        assert!(wrong("mongodb+srv://me:geheim@shop.net/?appName=x").contains("which database"));
        assert!(wrong("geheim").contains("mongodb://me:password"));
        assert!(wrong("mongodb://a:b/shop").contains("port"));
        assert!(wrong("mongodb://a/shop?authMechanism=MONGODB-X509").contains("another login"));
    }

    #[test]
    fn what_is_wrong() {
        let wrong = |text: &str| Address::read(text, 5432).err().unwrap_or_default();

        assert!(wrong("postgres://me:geheim@db").contains("which database"));
        assert!(wrong("postgres://db/shop").contains("who logs in"));
        assert!(wrong("geheim").contains("not right"));
        assert!(wrong("postgres://me@db:abc/shop").contains("port"));
        assert!(wrong("Server=db;Database=shop;Integrated Security=True").contains("Windows"));
        assert!(wrong("Server=.\\SQLEXPRESS;Database=shop;User ID=me").contains("localhost,1433"));
        assert!(wrong("Server=db;Password=\"a").contains("quote"));
    }
}
