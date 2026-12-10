//! The settings of `app.settings`, and the type `Secret`.
//!
//! The program has the values of every environment, and `MARTEKO_ENV` says which one
//! this is. What the environment itself says (`Mail__url`, as in .NET) goes before
//! that. Secrets come from a vault (`azure.rs`). It all happens once, before the
//! server starts, and everything that is wrong is said at once.

use std::collections::HashMap;

use crate::login::sha512;
use crate::place::Place;

/// A text that is never shown or sent.
#[derive(Clone, Default, PartialEq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: &str) -> Secret {
        Secret(text.to_string())
    }

    #[cfg(feature = "outside")]
    pub(crate) fn text(&self) -> &str {
        &self.0
    }

    /// Is this the secret? It takes as long for one that is almost right.
    pub fn fits(&self, text: &str) -> bool {
        let (one, two) = (sha512(self.0.as_bytes()), sha512(text.as_bytes()));
        // An empty one would let everybody in.
        !self.0.is_empty() && one.iter().zip(two).fold(0, |all, (a, b)| all | (a ^ b)) == 0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a Secret")
    }
}

/// A setting in one environment.
#[derive(Clone, Copy)]
pub enum Setting {
    Is(&'static str),
    /// Its name in the vault.
    Secret(&'static str),
    /// Only the environment of the program has it.
    Outside,
}

/// What a setting can be.
pub trait SettingType: Default {
    const NAME: &'static str;
    fn read(text: &str) -> Option<Self>;
}

impl SettingType for String {
    const NAME: &'static str = "Text";
    fn read(text: &str) -> Option<String> {
        Some(text.to_string())
    }
}

impl SettingType for i64 {
    const NAME: &'static str = "Number";
    fn read(text: &str) -> Option<i64> {
        text.trim().parse().ok()
    }
}

impl SettingType for f64 {
    const NAME: &'static str = "Decimal";
    fn read(text: &str) -> Option<f64> {
        text.trim().parse().ok().filter(|n: &f64| n.is_finite())
    }
}

impl SettingType for bool {
    const NAME: &'static str = "Boolean";
    fn read(text: &str) -> Option<bool> {
        // Azure and .NET write `True`.
        text.trim().to_ascii_lowercase().parse().ok()
    }
}

impl SettingType for Secret {
    const NAME: &'static str = "Secret";
    fn read(text: &str) -> Option<Secret> {
        (!text.is_empty()).then(|| Secret::new(text))
    }
}

/// Gives the secret with this name, or says what went wrong.
type Vault = Box<dyn FnMut(&str) -> Result<String, String>>;

/// `Place::Postgres` or `Place::SqlServer`: it still needs the address.
type FarPlace = fn(String) -> Place;

pub struct Settings {
    /// Which value of every setting. `None`: the environment is not known.
    at: Option<usize>,
    /// For messages: " for prd".
    place: String,
    /// This is somebody's own computer.
    home: bool,
    /// What the environment of the program says.
    outside: HashMap<String, String>,
    vault: Option<Vault>,
    testing: bool,
    wrong: Vec<String>,
}

impl Settings {
    /// `vaults` has the address of the vault for every environment.
    pub fn new(environments: &[&str], vaults: &[Option<&str>]) -> Settings {
        // Other programs can have names there that are not text.
        let outside = std::env::vars_os()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)));
        Settings::with(environments, vaults, outside.collect(), &open_vault)
    }

    fn with(
        environments: &[&str],
        vaults: &[Option<&str>],
        outside: HashMap<String, String>,
        open: &dyn Fn(&str) -> Vault,
    ) -> Settings {
        let mut out = Settings { outside, testing: false, ..Settings::for_tests() };
        let wanted = out.outside("MARTEKO_ENV").map_or("", |e| e.trim()).to_string();
        if !environments.is_empty() {
            out.at = environments.iter().position(|e| e.eq_ignore_ascii_case(&wanted));
            let names = environments.join(", ");
            match out.at {
                Some(at) => {
                    out.place = format!(" for {}", environments[at]);
                    out.home = at == 0;
                }
                None if wanted.is_empty() => out.wrong.push(format!(
                    "which environment is this? Set MARTEKO_ENV to one of these: {names}"
                )),
                None => out.wrong.push(format!(
                    "MARTEKO_ENV is \"{wanted}\", and app.settings has only these: {names}"
                )),
            }
        }
        // Who makes the vault (Bicep, Terraform) can also say where it is.
        let moved = out.outside("MARTEKO_VAULT").map(|v| v.trim().to_string());
        let moved = moved.filter(|v| !v.is_empty());
        let written = |at: usize| vaults.get(at).copied().flatten().map(String::from);
        let address = out.at.and_then(|at| moved.or_else(|| written(at)));
        out.vault = address.map(|a| open(a.trim_end_matches('/')));
        out
    }

    /// Tests are the same on every computer: the first environment, and nothing from
    /// outside. A secret is its own name there.
    pub fn for_tests() -> Settings {
        Settings {
            at: Some(0),
            place: String::new(),
            home: true,
            outside: HashMap::new(),
            vault: None,
            testing: true,
            wrong: Vec::new(),
        }
    }

    /// Linux sees a difference between `Mail__url` and `MAIL__URL`. Nobody means one.
    fn outside(&self, name: &str) -> Option<&String> {
        let same = || self.outside.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)).min();
        self.outside.get(name).or_else(|| same().map(|(_, value)| value))
    }

    /// One setting, like `url` of `Mail`.
    pub fn get<T: SettingType>(&mut self, group: &str, name: &str, values: &[Setting]) -> T {
        let Some(at) = self.at else {
            return T::default();
        };
        let why = match self.find(group, name, values[at]) {
            Ok((text, from)) => match T::read(&text) {
                Some(value) => return value,
                None if self.testing => return T::default(),
                // Never the value itself: it can be secret.
                None if text.is_empty() => format!("what is in {from} is empty"),
                None => format!("what is in {from} is not a {}", T::NAME),
            },
            Err(why) => why,
        };
        self.wrong.push(format!("{name} of {group}: {why}"));
        T::default()
    }

    /// Where the database is. `None` in front: in a file.
    pub fn database(&mut self, name: &str, places: &[(Option<FarPlace>, Setting)]) -> Place {
        let Some((Some(kind), address)) = self.at.map(|at| places[at]) else {
            return Place::Sqlite;
        };
        kind(self.get::<String>(name, "address", &vec![address; places.len()]))
    }

    /// Where MartekoDB is, including its limit for memory.
    pub fn database_with_memory(&mut self, name: &str, places: &[(Option<FarPlace>, Setting)], memory: &[Option<usize>]) -> Place {
        let place = self.database(name, places);
        match place {
            Place::MartekoAzure(address, _) => Place::MartekoAzure(address, self.at.and_then(|at| memory.get(at).copied().flatten())),
            place => place,
        }
    }

    /// `backup:` of the database, in every environment: when, where to, and how many days to
    /// keep it. `None`: there are no backups.
    #[cfg(feature = "own")]
    pub fn backups(&mut self, name: &str, all: &[Option<(crate::When, Setting, Option<u32>)>]) -> Option<crate::Backups> {
        let (when, to, keep) = self.at.and_then(|at| all[at])?;
        let to = self.get::<String>(name, "backup", &vec![to; all.len()]);
        match crate::own::backup::Keeper::read(&to) {
            Ok(to) => Some(crate::Backups { when, to, keep }),
            Err(e) => {
                self.wrong.push(format!("backup of {name}: {e}"));
                None
            }
        }
    }

    /// The value as text, and where it was.
    fn find(&mut self, group: &str, name: &str, value: Setting) -> Result<(String, String), String> {
        let outside = format!("{group}__{name}");
        if let Some(text) = self.outside(&outside) {
            // App Service leaves this when it could not fill in the secret itself.
            if text.starts_with("@Microsoft.KeyVault(") {
                return Err(format!(
                    "Azure could not read the secret for {outside}. The portal says why, next to that setting"
                ));
            }
            return Ok((text.clone(), outside));
        }
        let home = if self.home {
            format!(", or put it in app.local.settings: `{group}`, and below it `{name} = ...`")
        } else {
            String::new()
        };
        let place = &self.place;
        let missing =
            |what: &str| Err(format!("{what}{place}. Set {outside} in the environment{home}"));
        match value {
            Setting::Is(text) => Ok((text.to_string(), "app.settings".into())),
            Setting::Secret(secret) if self.testing => Ok((secret.to_string(), String::new())),
            Setting::Outside if self.testing => Ok((name.to_string(), String::new())),
            Setting::Secret(secret) => match &mut self.vault {
                Some(vault) => Ok((vault(secret)?, format!("the secret \"{secret}\""))),
                None => missing("there is no vault"),
            },
            Setting::Outside => missing("there is no value"),
        }
    }

    /// Everything was asked. Stops the program when something is wrong.
    pub fn done(self) {
        if self.wrong.is_empty() {
            return;
        }
        eprintln!("error: the server cannot start, because its settings are not right{}", self.place);
        for line in self.wrong {
            eprintln!("  - {line}");
        }
        std::process::exit(1);
    }
}

#[cfg(feature = "secrets")]
fn open_vault(address: &str) -> Vault {
    let mut vault = crate::azure::KeyVault::new(address);
    Box::new(move |name| vault.secret(name))
}

#[cfg(not(feature = "secrets"))]
fn open_vault(_: &str) -> Vault {
    Box::new(|_| Err("this program was made without a vault".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Setting::{Is, Outside, Secret as Hidden};

    fn settings(outside: &[(&str, &str)]) -> Settings {
        let outside = outside.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
        let open = |address: &str| -> Vault {
            let address = address.to_string();
            Box::new(move |name| match name {
                "gone" => Err("there is no secret \"gone\"".into()),
                _ => Ok(format!("{name} at {address}")),
            })
        };
        Settings::with(&["dev", "prd"], &[None, Some("https://v")], outside, &open)
    }

    #[test]
    fn the_right_value() {
        let values = [Is("5"), Is("50")];
        assert_eq!(settings(&[("MARTEKO_ENV", "dev")]).get::<i64>("Shop", "size", &values), 5);
        assert_eq!(settings(&[("MARTEKO_ENV", "PRD")]).get::<i64>("Shop", "size", &values), 50);
        // The environment goes first, with or without the same capitals.
        for name in ["Shop__size", "SHOP__SIZE"] {
            let mut s = settings(&[("MARTEKO_ENV", "prd"), (name, "7")]);
            assert_eq!(s.get::<i64>("Shop", "size", &values), 7);
            assert!(s.wrong.is_empty());
        }
        let mut s = settings(&[("MARTEKO_ENV", "prd"), ("A__on", "True")]);
        assert!(s.get::<bool>("A", "on", &[Is("false"), Is("false")]));
        assert_eq!(s.get::<f64>("A", "part", &[Is("1"), Is("-2.5")]), -2.5);
        assert_eq!(s.get::<String>("A", "key", &[Outside, Hidden("k")]), "k at https://v");
        assert!(s.wrong.is_empty());
        let mut moved = settings(&[("MARTEKO_ENV", "prd"), ("MARTEKO_VAULT", "https://w/")]);
        assert!(moved.get::<Secret>("A", "key", &[Outside, Hidden("k")]).fits("k at https://w"));
    }

    #[test]
    fn what_is_wrong() {
        let wrong = |s: Settings| s.wrong.join("\n");
        assert!(wrong(settings(&[])).contains("Set MARTEKO_ENV to one of these: dev, prd"));
        let mut other = settings(&[("MARTEKO_ENV", "acc")]);
        // One message is enough.
        other.get::<i64>("A", "n", &[Is("1"), Is("1")]);
        assert_eq!(wrong(other), "MARTEKO_ENV is \"acc\", and app.settings has only these: dev, prd");

        let mut s = settings(&[("MARTEKO_ENV", "dev")]);
        s.get::<Secret>("Mail", "key", &[Hidden("k"), Hidden("k")]);
        let said = wrong(s);
        assert!(said.contains("key of Mail: there is no vault for dev. Set Mail__key"), "{said}");
        assert!(said.contains("app.local.settings"), "{said}");

        let mut s = settings(&[
            ("MARTEKO_ENV", "prd"),
            ("A__size", "hunter2"),
            ("A__key", ""),
            ("A__ref", "@Microsoft.KeyVault(SecretUri=x)"),
        ]);
        s.get::<i64>("A", "size", &[Is("1"), Is("1")]);
        s.get::<Secret>("A", "key", &[Outside, Outside]);
        s.get::<Secret>("A", "other", &[Outside, Outside]);
        s.get::<String>("A", "ref", &[Outside, Outside]);
        s.get::<String>("A", "gone", &[Outside, Hidden("gone")]);
        let said: Vec<&str> = s.wrong.iter().map(String::as_str).collect();
        assert_eq!(said[0], "size of A: what is in A__size is not a Number");
        assert_eq!(said[1], "key of A: what is in A__key is empty");
        assert_eq!(said[2], "other of A: there is no value for prd. Set A__other in the environment");
        assert!(said[3].starts_with("ref of A: Azure could not read the secret"));
        assert_eq!(said[4], "gone of A: there is no secret \"gone\"");
    }

    #[test]
    fn without_environments() {
        let none = Settings::with(&[], &[None], HashMap::new(), &|_| unreachable!());
        assert_eq!((none.at, none.wrong.len()), (Some(0), 0));
    }

    #[test]
    fn a_secret() {
        let key = Secret::new("abc");
        assert!(key.fits("abc") && !key.fits("abd") && !key.fits("") && !key.fits("abcd"));
        assert!(!Secret::default().fits(""));
        assert_eq!(format!("{key:?}"), "a Secret");
        let mut s = Settings::for_tests();
        assert!(s.get::<Secret>("A", "key", &[Hidden("a-key")]).fits("a-key"));
        assert_eq!(s.get::<i64>("A", "size", &[Hidden("size")]), 0);
        assert!(s.wrong.is_empty());
    }
}
