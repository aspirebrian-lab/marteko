use std::collections::{HashMap, HashSet};

use crate::error::Error;
use crate::lexer::{Line, StrPart, Tok, Token};
use crate::parser::Program;

pub(crate) const FILE: &str = "architecture.mko";

#[derive(Clone, Debug)]
pub(crate) struct Architecture {
    preset: Preset,
    projects: Vec<Project>,
    references: HashSet<(usize, usize)>,
    exports: HashSet<(usize, String)>,
    symbols: HashMap<String, (usize, String)>,
}

#[derive(Clone, Debug)]
struct Project {
    name: String,
    path: String,
    role: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Preset {
    Clean,
    Layered,
    Modular,
    Custom,
}

impl Preset {
    fn roles(self) -> &'static [&'static str] {
        match self {
            Self::Clean | Self::Custom => &[
                "domain",
                "application",
                "infrastructure",
                "presentation",
                "startup",
            ],
            Self::Layered => &["presentation", "business", "data"],
            Self::Modular => &[],
        }
    }

    fn allows(self, from: &Project, to: &Project) -> bool {
        match self {
            Self::Clean => match from.role.as_str() {
                "startup" => to.role != "startup",
                "application" => to.role == "domain",
                "infrastructure" | "presentation" => {
                    matches!(to.role.as_str(), "application" | "domain")
                }
                _ => false,
            },
            Self::Layered => matches!(
                (from.role.as_str(), to.role.as_str()),
                ("presentation", "business") | ("business", "data")
            ),
            Self::Modular | Self::Custom => true,
        }
    }
}

const CHOOSE_PRESET: &str = "choose architecture Clean, Layered, Modular or Custom";

fn error(token: &Token, message: impl Into<String>) -> Error {
    Error::new(token.line, token.col, token.len, message)
}

impl Architecture {
    pub(crate) fn parse(lines: &[Line]) -> Result<Self, Error> {
        let Some(header) = lines.first() else {
            return Err(Error::new(1, 1, 1, CHOOSE_PRESET));
        };
        let preset = match header.tokens.as_slice() {
            [a, preset] if header.indent == 0 && a.is("architecture") => match preset.word() {
                Some("Clean") => Preset::Clean,
                Some("Layered") => Preset::Layered,
                Some("Modular") => Preset::Modular,
                Some("Custom") => Preset::Custom,
                _ => return Err(error(preset, CHOOSE_PRESET)),
            },
            _ => {
                return Err(error(&header.tokens[0], CHOOSE_PRESET));
            }
        };
        let mut architecture = Self {
            preset,
            projects: Vec::new(),
            references: HashSet::new(),
            exports: HashSet::new(),
            symbols: HashMap::new(),
        };
        let mut declarations = Vec::new();
        let mut rules = false;
        for line in &lines[1..] {
            let tokens = line.tokens.as_slice();
            if line.indent == 0 {
                rules = matches!(tokens, [word] if word.is("rules"));
                if rules {
                    continue;
                }
                if let [project, name, at, path, rest @ ..] = tokens
                    && project.is("project")
                    && at.is("at")
                {
                    architecture.add_project(name, path, rest)?;
                    continue;
                }
            }
            declarations.push((rules && line.indent > 0, line));
        }
        if architecture.projects.is_empty() {
            return Err(error(&header.tokens[0], "declare at least one project"));
        }
        let mut overrides = HashMap::new();
        let mut edges = Vec::new();
        for (in_rules, line) in declarations {
            let tokens = line.tokens.as_slice();
            match tokens {
                [rule, from, to, reference, target]
                    if in_rules
                        && (rule.is("allow") || rule.is("forbid"))
                        && to.is("to")
                        && reference.is("reference") =>
                {
                    let pair = (architecture.project(from)?, architecture.project(target)?);
                    if overrides.insert(pair, rule.is("allow")).is_some() {
                        return Err(error(rule, "a rule for this project pair already exists"));
                    }
                }
                [reference, from, to, target]
                    if line.indent == 0 && reference.is("reference") && to.is("to") =>
                {
                    edges.push((
                        architecture.project(from)?,
                        architecture.project(target)?,
                        target,
                    ));
                }
                [export, project, name] if line.indent == 0 && export.is("export") => {
                    let project = architecture.project(project)?;
                    let symbol = name
                        .word()
                        .ok_or_else(|| error(name, "expected a declaration name"))?;
                    if !architecture.exports.insert((project, symbol.into())) {
                        return Err(error(name, "this declaration is exported already"));
                    }
                }
                _ => {
                    return Err(error(
                        &tokens[0],
                        "expected a project, reference, export or rules block",
                    ));
                }
            }
        }
        for (from, target, token) in edges {
            let source = &architecture.projects[from];
            let destination = &architecture.projects[target];
            let permitted = overrides
                .get(&(from, target))
                .copied()
                .unwrap_or_else(|| preset.allows(source, destination));
            if !permitted {
                let rule = if overrides.contains_key(&(from, target)) {
                    "a forbid rule".to_string()
                } else {
                    format!("the {preset:?} preset")
                };
                return Err(error(
                    token,
                    format!(
                        "{rule} blocks {} from referencing {}",
                        source.name, destination.name
                    ),
                ));
            }
            if architecture.reaches(target, from) {
                return Err(error(
                    token,
                    format!(
                        "this reference creates a project cycle: {} to {}",
                        source.name, destination.name
                    ),
                ));
            }
            if !architecture.references.insert((from, target)) {
                return Err(error(token, "this project reference exists already"));
            }
        }
        Ok(architecture)
    }

    fn project(&self, token: &Token) -> Result<usize, Error> {
        self.projects
            .iter()
            .position(|p| token.is(&p.name))
            .ok_or_else(|| error(token, "unknown project"))
    }

    fn add_project(&mut self, name: &Token, path: &Token, role: &[Token]) -> Result<(), Error> {
        let name = name
            .word()
            .ok_or_else(|| error(name, "expected a project name"))?;
        let Tok::Str(parts) = &path.tok else {
            return Err(error(path, "expected a quoted project folder"));
        };
        let [StrPart::Text(folder)] = parts.as_slice() else {
            return Err(error(path, "expected a fixed project folder"));
        };
        if folder.contains(['\\', ':'])
            || folder.split('/').any(|part| {
                part.is_empty()
                    || part.starts_with('.')
                    || matches!(part, "public" | "dist" | "target")
            })
        {
            return Err(error(
                path,
                "use a relative source folder such as `src/domain`",
            ));
        }
        let role = match role {
            [] if matches!(self.preset, Preset::Modular | Preset::Custom) => "",
            [] => {
                return Err(error(
                    path,
                    format!(
                        "add a project role using `as`: {}",
                        self.preset.roles().join(", ")
                    ),
                ));
            }
            [as_word, role] if as_word.is("as") => match role.word() {
                Some(name) if self.preset.roles().contains(&name) => name,
                _ if self.preset == Preset::Modular => {
                    return Err(error(
                        role,
                        "Modular projects have no layer role; remove the as clause",
                    ));
                }
                _ => {
                    return Err(error(
                        role,
                        format!(
                            "choose a project role for {:?}: {}",
                            self.preset,
                            self.preset.roles().join(", ")
                        ),
                    ));
                }
            },
            _ => {
                return Err(error(
                    path,
                    format!("expected a project declaration for {:?}", self.preset),
                ));
            }
        };
        let folder = source_path(folder);
        for project in &self.projects {
            if project.name == name {
                return Err(error(path, "this project name exists already"));
            }
            if project.path == folder
                || inside(&project.path, &folder)
                || inside(&folder, &project.path)
            {
                return Err(error(path, "project folders must not overlap"));
            }
        }
        self.projects.push(Project {
            name: name.into(),
            path: folder,
            role: role.into(),
        });
        Ok(())
    }

    fn reaches(&self, start: usize, target: usize) -> bool {
        let mut pending = vec![start];
        let mut seen = HashSet::new();
        while let Some(project) = pending.pop() {
            if project == target {
                return true;
            }
            if seen.insert(project) {
                pending.extend(
                    self.references
                        .iter()
                        .filter_map(|&(from, to)| (from == project).then_some(to)),
                );
            }
        }
        false
    }

    fn owner(&self, file: &str) -> Option<usize> {
        let file = source_path(file);
        if file.split('/').any(|part| matches!(part, "" | "." | "..")) {
            return None;
        }
        self.projects
            .iter()
            .position(|project| inside(&file, &project.path))
    }

    pub(crate) fn learn(&mut self, programs: &[(String, Program)]) -> Result<(), Error> {
        for (file, p) in programs {
            if file == FILE || crate::parser::is_settings(file) {
                continue;
            }
            let project = self.owner(file).ok_or_else(|| {
                Error::new(
                    1,
                    1,
                    1,
                    format!("`{file}` is outside every declared project"),
                )
                .in_file(file)
            })?;
            if self.preset == Preset::Clean
                && let Some(tok) = p
                    .server
                    .as_ref()
                    .map(|(_, tok)| tok)
                    .or_else(|| p.hooks.first().map(|hook| &hook.function.tok))
                && self.projects[project].role != "startup"
            {
                return Err(error(
                    tok,
                    "put the server composition in the Clean startup project",
                )
                .in_file(file));
            }
            let names = p
                .types
                .iter()
                .map(|d| d.name.as_str())
                .chain(
                    p.classes
                        .iter()
                        .filter(|d| {
                            !p.apis
                                .iter()
                                .any(|api| crate::parser::api_class(&api.name) == d.name)
                        })
                        .map(|d| d.name.as_str()),
                )
                .chain(p.contracts.iter().map(|d| d.name.as_str()))
                .chain(p.databases.iter().map(|d| d.name.as_str()))
                .chain(p.choices.iter().map(|d| d.name.as_str()))
                .chain(p.screen().into_iter().map(|(name, _)| name.as_str()))
                .chain(
                    p.actions
                        .iter()
                        .map(|f| f.name.trim_start_matches("__action_")),
                )
                .chain(
                    p.functions
                        .iter()
                        .filter(|_| p.screen().is_none())
                        .map(|f| f.name.as_str()),
                );
            for name in names {
                self.learn_symbol(name, name, project, file)?;
            }
            for choice in &p.choices {
                for case in &choice.cases {
                    self.learn_symbol(&case.name, &choice.name, project, file)?;
                }
            }
        }
        for (project, name) in &self.exports {
            if self.symbols.get(name) != Some(&(*project, name.clone())) {
                return Err(Error::new(
                    1,
                    1,
                    1,
                    format!(
                        "`{name}` is not a declaration of {}",
                        self.projects[*project].name
                    ),
                )
                .in_file(FILE));
            }
        }
        Ok(())
    }

    fn learn_symbol(
        &mut self,
        name: &str,
        export: &str,
        project: usize,
        file: &str,
    ) -> Result<(), Error> {
        if self
            .symbols
            .insert(name.into(), (project, export.into()))
            .is_some()
        {
            return Err(Error::new(
                1,
                1,
                1,
                format!("`{name}` must have one declaration across the projects"),
            )
            .in_file(file));
        }
        Ok(())
    }

    pub(crate) fn access(&self, file: &str, name: &str, token: &Token) -> Result<(), Error> {
        let (Some((target, export)), Some(from)) = (self.symbols.get(name), self.owner(file))
        else {
            return Ok(());
        };
        if from == *target {
            return Ok(());
        }
        let source = &self.projects[from].name;
        let destination = &self.projects[*target].name;
        if !self.references.contains(&(from, *target)) {
            return Err(error(
                token,
                format!("{source} needs a direct reference to {destination} to use `{name}`"),
            )
            .in_file(file));
        }
        if !self.exports.contains(&(*target, export.clone())) {
            return Err(
                error(token, format!("{destination} does not export `{export}`")).in_file(file),
            );
        }
        Ok(())
    }

    pub(crate) fn same_project(&self, first: &str, second: &str) -> bool {
        self.owner(first) == self.owner(second)
    }
}

fn inside(file: &str, folder: &str) -> bool {
    file.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn source_path(file: &str) -> String {
    let path = file.replace('\\', "/");
    if cfg!(windows) {
        path.to_ascii_lowercase()
    } else {
        path
    }
}
