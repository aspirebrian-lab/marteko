//! `app.settings`: the settings of a server, and `uses: Mail mail`.
//!
//! Every value is in the program, for every environment. So one program works
//! everywhere, and no file can get lost. `marteko-server` picks the right ones when
//! the server starts, and asks the vault for what is secret.

use super::*;
use crate::parser::{BackupDef, DatabaseKind, PlaceDef, SettingValue, SettingsFile, value_text};

/// Only a server has settings.
pub(super) fn check_files(programs: &[(String, Program)]) -> Result<(), Error> {
    if programs[0].1.server.is_some() {
        return Ok(());
    }
    let start = &programs[0].0;
    let found = programs.iter().find(|(_, p)| p.settings.is_some() || !p.local_settings.is_empty());
    let Some((file, p)) = found else {
        return Ok(());
    };
    let help = if programs[0].1.page.is_some() {
        "everyone can read what a page has; keep the settings on the server".into()
    } else {
        format!("start {start} with `server` and a name, like `server Chat`")
    };
    let tok = p.types.first().map(|d| &d.tok).or(p.local_settings.first().map(|s| &s.group.1));
    let e = match tok {
        Some(tok) => tok_err(tok, "only a server has settings"),
        None => Error::new(1, 1, 1, "only a server has settings"),
    };
    Err(e.help(help).in_file(file))
}

impl Compiler {
    pub(super) fn learn_settings(&mut self, programs: &[(String, Program)]) -> Result<(), Error> {
        let Some(file) = programs.iter().find_map(|(_, p)| p.settings.as_ref()) else {
            let local = programs.iter().find_map(|(f, p)| Some((f, p.local_settings.first()?)));
            return match local {
                None => Ok(()),
                Some((f, s)) => Err(tok_err(&s.group.1, "there is no app.settings yet")
                    .help(format!("make that file first, with `settings {}`; this one is only for your own computer", s.group.0))
                    .in_file(f)),
            };
        };
        self.settings = Some(file.clone());
        if let Some(https) = programs.iter().find_map(|(_, p)| p.types.iter().find(|d| d.name == "Https")) {
            for name in ["certificate", "key"] {
                let Some(field) = https.fields.iter().find(|f| f.name == name) else {
                    return Err(tok_err(&https.tok, format!("settings Https needs `Text {name}`"))
                        .in_file(crate::parser::FILE));
                };
                if field.ty.show() != "Text" {
                    return Err(tok_err(&field.tok, format!("`{name}` in settings Https must be Text"))
                        .in_file(crate::parser::FILE));
                }
            }
            for field in &https.fields {
                if !["certificate", "key"].contains(&field.name.as_str()) {
                    return Err(tok_err(&field.tok, "settings Https only has `Text certificate` and `Text key`")
                        .in_file(crate::parser::FILE));
                }
            }
        }
        for (name, p) in programs {
            self.learn_local(&p.local_settings, programs).map_err(|e| e.in_file(name))?;
            for d in p.classes.iter().filter(|d| !d.settings.is_empty()) {
                self.check_class(d).map_err(|e| e.in_file(name))?;
            }
        }
        Ok(())
    }

    /// The names of a class: is none of them used twice?
    fn check_class(&self, d: &ClassDef) -> Result<(), Error> {
        for (i, s) in d.settings.iter().enumerate() {
            let others = d.inputs.iter().chain(&d.uses).chain(&d.settings[..i]).map(|f| &f.name);
            if others.chain(d.methods.iter().map(|f| &f.name)).any(|n| *n == s.name) {
                return Err(tok_err(&s.tok, format!("`{}` exists already", s.name))
                    .help("give these settings another name"));
            }
        }
        Ok(())
    }

    /// `app.local.settings`: every value must be a setting of `app.settings`.
    fn learn_local(
        &mut self,
        values: &[crate::parser::LocalSetting],
        programs: &[(String, Program)],
    ) -> Result<(), Error> {
        let file = programs.iter().find(|(_, p)| p.settings.is_some());
        let groups = &file.expect("there are settings").1.types;
        for s in values {
            let (group, name) = (&s.group.0, &s.name.0);
            let place = self.settings.as_ref().and_then(|s| s.database.as_ref());
            if place.is_some_and(|p| p.name == *group) {
                if name != "address" {
                    return Err(tok_err(&s.name.1, format!("a database has no `{name}` here"))
                        .help("write `address = \"...\"`"));
                }
                let value = value_text(&s.value, s.minus, "Text")?;
                self.local_settings.push((format!("{group}__{name}"), value));
                continue;
            }
            let Some(def) = groups.iter().find(|d| d.name == *group) else {
                let e = tok_err(&s.group.1, format!("app.settings has no `settings {group}`"));
                return Err(match closest(group, groups.iter().map(|d| d.name.as_str())) {
                    Some(s) => e.help(format!("did you mean `{s}`?")),
                    None => e.help("describe them there first"),
                });
            };
            let Some(field) = def.fields.iter().find(|f| f.name == *name) else {
                let e = tok_err(&s.name.1, format!("{group} has no setting `{name}`"));
                return Err(match closest(name, def.fields.iter().map(|f| f.name.as_str())) {
                    Some(s) => e.help(format!("did you mean `{s}`?")),
                    None => e.help("describe it in app.settings first"),
                });
            };
            let value = value_text(&s.value, s.minus, &field.ty.show())?;
            self.local_settings.push((format!("{group}__{name}"), value));
        }
        Ok(())
    }

    pub(super) fn is_settings(&self, name: &str) -> bool {
        self.settings.as_ref().is_some_and(|s| s.groups.iter().any(|g| g.name == name))
    }

    /// The start of a function: the settings that it can use, itself or through its
    /// class.
    pub(super) fn enter_settings(
        &mut self,
        f: &Function,
        class: Option<&str>,
    ) -> Result<(), Error> {
        if let Some(c) = class {
            for (name, group) in self.classes[c].settings.clone() {
                let var = settings_var(&group);
                let note = format!("from {}", crate::parser::FILE);
                let var = self.index.described(&format!("{c}.{name}"), note, var);
                self.scopes[0].insert(name, var);
            }
        }
        for s in &f.settings {
            if self.lookup(&s.name).is_some() || self.services_here.contains_key(&s.name) {
                return Err(tok_err(&s.tok, format!("`{}` exists already", s.name))
                    .help("give these settings another name"));
            }
            let mut var = settings_var(&s.ty.show());
            var.note = format!("from {}", crate::parser::FILE);
            let var = self.index.made(&s.tok, &s.name, var);
            self.scopes[0].insert(s.name.clone(), var);
        }
        Ok(())
    }

    /// Does the server need a vault?
    pub(super) fn has_secrets(&self) -> bool {
        let Some(SettingsFile { groups, database, .. }) = self.settings.as_ref().filter(|_| !self.testing) else {
            return false;
        };
        let mut values = groups.iter().flat_map(|g| g.values.iter().flatten());
        let mut places = database.iter().flat_map(|d| &d.places);
        let secret = |v: &Option<SettingValue>| matches!(v, Some(SettingValue::Secret(_)));
        let hidden = |b: &BackupDef| matches!(b.to, SettingValue::Secret(_));
        values.any(secret) || places.any(|p| secret(&p.address) || p.backup.as_ref().is_some_and(hidden))
    }

    /// The Rust code that reads the settings, once.
    pub(super) fn settings_def(&self) -> String {
        let Some(file) = self.settings.as_ref().filter(|_| self.reads_settings()) else {
            return String::new();
        };
        let names: Vec<&String> = file.environments.iter().map(|(n, _)| n).collect();
        let mut fields = String::new();
        let mut made = String::new();
        for g in &file.groups {
            let name = &g.name;
            writeln!(fields, "    {name}: {name},").unwrap();
            writeln!(made, "        {name}: {name} {{").unwrap();
            for ((field, _), values) in self.types[name].iter().zip(&g.values) {
                let values: Vec<String> = values.iter().map(setting).collect();
                writeln!(
                    made,
                    "            {}: __from.get({name:?}, {field:?}, &[{}]),",
                    ident(field),
                    values.join(", ")
                )
                .unwrap();
            }
            made.push_str("        },\n");
        }
        // A test has its own database, in memory.
        if let Some(database) = file.database.as_ref().filter(|_| !self.testing) {
            let places: Vec<String> = database
                .places
                .iter()
                .map(|PlaceDef { kind, address, memory, .. }| match kind {
                    DatabaseKind::Sqlite => format!("(None, {})", setting(address)),
                    // It needs no address.
                    DatabaseKind::Marteko => format!("(Some(|_| ::marteko_server::Place::Marteko({memory:?})), ::marteko_server::Setting::Is(\"\"))"),
                    DatabaseKind::MartekoAzure => format!("(Some(|address| ::marteko_server::Place::MartekoAzure(address, None)), {})", setting(address)),
                    kind => format!("(Some(::marteko_server::Place::{kind:?}), {})", setting(address)),
                })
                .collect();
            fields.push_str("    __database: ::marteko_server::Place,\n");
            if database.places.iter().any(|place| place.memory.is_some()) {
                let memories = database.places.iter().map(|p| format!("{:?}", p.memory)).collect::<Vec<_>>().join(", ");
                writeln!(made, "        __database: __from.database_with_memory({:?}, &[{}], &[{}]),", database.name, places.join(", "), memories).unwrap();
            } else {
                writeln!(made, "        __database: __from.database({:?}, &[{}]),", database.name, places.join(", ")).unwrap();
            }
            if self.backups().next().is_some() {
                let backup = |BackupDef { when, to, keep, .. }: &BackupDef| {
                    format!("Some((::marteko_server::When::{}, {}, {keep:?}))", when.rust(), setting(&Some(to.clone())))
                };
                let all: Vec<String> = database.places.iter().map(|p| p.backup.as_ref().map_or("None".into(), backup)).collect();
                fields.push_str("    __backups: ::std::sync::Mutex<Option<::marteko_server::Backups>>,\n");
                writeln!(made, "        __backups: ::std::sync::Mutex::new(__from.backups({:?}, &[{}])),", database.name, all.join(", ")).unwrap();
            }
        }
        let from = if self.testing {
            "for_tests()".to_string()
        } else {
            format!("new(&{names:?}, &{:?})", file.vaults)
        };
        format!(
            "struct __Settings {{
{fields}}}

static __SETTINGS: ::std::sync::LazyLock<__Settings> = ::std::sync::LazyLock::new(|| {{
    let mut __from = ::marteko_server::Settings::{from};
    let __out = __Settings {{
{made}    }};
    __from.done();
    __out
}});

"
        )
    }

    /// The backups that this program makes.
    pub(super) fn backups(&self) -> impl Iterator<Item = &BackupDef> {
        let database = self.settings.as_ref().filter(|_| !self.testing).and_then(|s| s.database.as_ref());
        database.into_iter().flat_map(|d| d.places.iter().filter_map(|p| p.backup.as_ref()))
    }

    fn reads_settings(&self) -> bool {
        let file = self.settings.as_ref();
        file.is_some_and(|s| !s.groups.is_empty() || (s.database.is_some() && !self.testing))
    }

    /// The first line of `main`: what is missing must be known at once.
    pub(super) fn read_settings(&self) -> &'static str {
        if self.testing || !self.reads_settings() {
            return "";
        }
        "    ::std::sync::LazyLock::force(&__SETTINGS);\n"
    }

    /// `Mail` is not a service or a database: what to write then?
    pub(super) fn settings_without_name(&self, name: &str, tok: &Token) -> Option<Error> {
        self.is_settings(name).then(|| {
            tok_err(tok, "these settings have no name yet")
                .help(format!("write `uses: {name} {}`", lower_first(name)))
        })
    }
}

/// Rust code for where a value is.
fn setting(value: &Option<SettingValue>) -> String {
    match value {
        None => "::marteko_server::Setting::Outside".into(),
        Some(SettingValue::Is(v)) => format!("::marteko_server::Setting::Is({v:?})"),
        Some(SettingValue::Secret(v)) => format!("::marteko_server::Setting::Secret({v:?})"),
    }
}

fn settings_var(group: &str) -> Var {
    let mut var = Var::new(Type::Named(group.into(), Vec::new()), format!("__SETTINGS.{group}"));
    var.readonly = true;
    var.readonly_why = Some("settings stay the same while the server runs; change them in app.settings");
    var
}
