//! Writes the files that a person would otherwise have to write by hand.
//!
//! Only the dashboard uses this. A command for it would let an agent widen its own access.

use crate::adapter::{self, Model};
use crate::config::{AdapterKind, Home, Project};
use crate::files;
use crate::handoff::{self, Handoff, HandoffTask};
use crate::model::{Ending, Machine, ModelChoice};
use jiff::Timestamp;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// Finds the program of an agent on this computer.
pub type Search = fn(AdapterKind) -> Option<PathBuf>;

/// The agents that the setup offers: the provider name, the name for people and the adapter.
const AGENTS: [(&str, &str, AdapterKind); 2] = [
    ("claude", "Claude Code", AdapterKind::Claude),
    ("codex", "Codex", AdapterKind::Codex),
];

/// Returns the name for people of the agent that `provider` stands for.
pub fn title(provider: &str) -> &str {
    let known = AGENTS.iter().find(|(name, ..)| *name == provider);
    known.map_or(provider, |(_, title, _)| title)
}

/// The programs that heavy work waits for unless the settings say otherwise.
const HEAVY_PROGRAMS: [&str; 2] = ["UnrealEditor.exe", "UnrealEditor-Cmd.exe"];

/// Why a file wasn't written.
#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    /// The input can't be used.
    #[error("{0}")]
    Refused(String),
    /// There is something already, which is never overwritten.
    #[error("{0} exists already")]
    Exists(PathBuf),
    /// The content can't be written as TOML.
    #[error("the settings can't be written: {0}")]
    Format(#[from] toml::ser::Error),
    /// The file can't be written.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// An agent program, as found on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    /// The name of the provider in handoffs.
    pub provider: &'static str,
    /// The name for people.
    pub title: &'static str,
    /// The adapter.
    pub adapter: AdapterKind,
    /// Where the program is, if it was found.
    pub program: Option<PathBuf>,
    /// Why it can't work right now, if it can't.
    pub problem: Option<String>,
    /// The models to choose from. Empty if they are not known.
    pub models: Vec<Model>,
}

/// Looks for all agents and asks each about its account, without using a model.
pub fn find_agents(search: Search) -> Vec<Agent> {
    let look = |(provider, title, kind)| {
        let program = search(kind);
        let problem = match &program {
            None => Some("not found on this computer".to_owned()),
            Some(program) => match adapter::adapter(kind).preflight(program) {
                // A usage limit passes by itself, so the agent is set up correctly.
                Ok(()) | Err(Ending::Quota { .. }) => None,
                Err(Ending::Halt { reason }) => Some(reason),
                Err(Ending::NeverStarted { detail } | Ending::Transient { detail }) => Some(detail),
                Err(_) => Some("it gave no usable answer".to_owned()),
            },
        };
        let usable = program.as_ref().filter(|_| problem.is_none());
        let models = usable.map(|program| adapter::adapter(kind).models(program));
        Agent {
            provider,
            title,
            adapter: kind,
            models: models.unwrap_or_default(),
            program,
            problem,
        }
    };
    AGENTS.map(look).into()
}

/// How to use one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    /// The adapter.
    pub adapter: AdapterKind,
    /// The model, or `None` for what the program itself is set to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The reasoning effort, or `None` for what the program itself is set to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// The first `config.toml` of an installation.
#[derive(Debug, Serialize)]
struct FirstSettings<'a> {
    /// What to know about the machine.
    machine: BTreeMap<&'a str, [&'a str; 2]>,
    /// The agents by provider name.
    providers: &'a BTreeMap<String, Choice>,
}

/// Writes the first settings of `home` with the chosen agents.
///
/// # Errors
///
/// Returns an error if no agent was chosen, there are settings already or the file can't be written.
pub fn write_settings(home: &Home, providers: &BTreeMap<String, Choice>) -> Result<(), SetupError> {
    if providers.is_empty() {
        return Err(SetupError::Refused("choose at least one agent".to_owned()));
    }
    let settings = FirstSettings {
        machine: BTreeMap::from([("heavy_programs", HEAVY_PROGRAMS)]),
        providers,
    };
    write_new(&home.settings_file(), &toml::to_string(&settings)?)
}

/// Returns an ID for the project in `folder`, which is the name of the folder where possible.
pub fn suggest_id(folder: &Path) -> String {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    shorten(&name, handoff::MAX_ID_LENGTH)
}

/// Returns `name` with everything that an ID can't have replaced, at most `length` long.
fn shorten(name: &str, length: usize) -> String {
    let mut id = String::new();
    for character in name.chars() {
        if handoff::is_id_character(character) {
            id.push(character);
        } else if !id.ends_with('-') {
            id.push('-');
        }
    }
    id.trim_matches('-').chars().take(length).collect()
}

/// The first `project.toml` of a project.
#[derive(Debug, Serialize)]
struct FirstProject<'a> {
    /// The folders that hold no work.
    ignore: Vec<&'a str>,
    /// The folders of the project.
    workspaces: BTreeMap<&'a str, &'a Path>,
}

/// Registers the project in `folder` as `id` and returns the new project file.
///
/// Handoffs can use its folder as the workspace `code`. Checks have to be added by hand.
///
/// # Errors
///
/// Returns an error if the folder or the ID can't be used, or the project exists already.
pub fn add_project(home: &Home, id: &str, folder: &Path) -> Result<PathBuf, SetupError> {
    if let Some(problem) = handoff::id_problem(id) {
        return Err(SetupError::Refused(problem));
    }
    let refused = |what: &str| SetupError::Refused(format!("{} {what}", folder.display()));
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(refused("is not a folder"));
    }
    if home.overlaps(folder) {
        return Err(refused("contains or is part of ettin's own folder"));
    }
    let project = FirstProject {
        ignore: ignored_folders(folder)?,
        workspaces: BTreeMap::from([("code", folder)]),
    };
    let file = home.project_file(id);
    let help = "# Add the commands that prove the work, see \"Files\" in the README of ettin.\n";
    write_new(&file, &format!("{help}{}", toml::to_string(&project)?))?;
    Ok(file)
}

/// A handoff as a person describes it in the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wish {
    /// The project.
    pub project: String,
    /// What to call it.
    pub title: String,
    /// The instructions for the agent.
    pub brief: String,
    /// The provider that does it.
    pub provider: String,
    /// The runs that have to succeed first.
    pub after: Vec<String>,
    /// The time before which it doesn't start.
    pub start_at: Option<Timestamp>,
    /// Whether it runs next to others.
    pub parallel: bool,
    /// The task whose work it checks, as `run/task`.
    pub checks: Option<String>,
    /// The model, as far as the person chose one.
    pub choice: ModelChoice,
}

impl Wish {
    /// Returns the handoff called `id` that does this in `project`.
    ///
    /// The agent may use every folder of the project, but one that checks other work only reads.
    pub fn handoff(&self, id: String, project: &Project) -> Handoff {
        let folders: Vec<String> = project.workspaces.keys().cloned().collect();
        let (read, write) = if self.checks.is_some() {
            (folders, Vec::new())
        } else {
            (Vec::new(), folders)
        };
        let task = HandoffTask {
            id: "work".to_owned(),
            provider: self.provider.clone(),
            brief: self.brief.clone(),
            depends_on: Vec::new(),
            read,
            write,
            // Checks are mostly builds and tests.
            machine: if project.checks.is_empty() {
                Machine::Light
            } else {
                Machine::Heavy
            },
            criteria: Vec::new(),
            checks: project.checks.keys().cloned().collect(),
            reviews: self.checks.clone(),
            model: self.choice.model.clone(),
            effort: self.choice.effort.clone(),
        };
        Handoff {
            id,
            project: self.project.clone(),
            title: self.title.clone(),
            window_hours: None,
            documents: Vec::new(),
            after: self.after.clone(),
            start_at: self.start_at.map(|time| time.to_string()),
            parallel: self.parallel,
            snapshot: Vec::new(),
            tasks: vec![task],
        }
    }
}

/// Returns an ID made from `title` that isn't `taken` yet.
pub fn free_id(title: &str, taken: impl Fn(&str) -> bool) -> String {
    // The number at the end needs some room.
    let words = shorten(title, handoff::MAX_ID_LENGTH - 5).to_lowercase();
    let base = if handoff::id_problem(&words).is_some() {
        "handoff".to_owned()
    } else {
        words
    };
    let numbered = (2_u32..).map(|number| format!("{base}-{number}"));
    let mut names = std::iter::once(base.clone()).chain(numbered);
    names.find(|name| !taken(name)).unwrap_or(base)
}

/// The ID of the project for the first try.
pub const PRACTICE: &str = "practice";

/// Creates the project for the first try next to the folder of `home`, unless it is there.
///
/// # Errors
///
/// Returns an error if the folder or the project can't be created.
pub fn add_practice(home: &Home) -> Result<(), SetupError> {
    if home.project_file(PRACTICE).exists() {
        return Ok(());
    }
    let folder = home.path().with_file_name("ettin-practice");
    std::fs::create_dir_all(&folder)?;
    add_project(home, PRACTICE, &folder).map(|_| ())
}

/// Returns the two small handoffs of the first try, for one or two `providers`.
///
/// The second one checks the first one, which shows how agents work together.
pub fn practice(providers: &[String], id: impl Fn(&str) -> String) -> Vec<(String, Wish)> {
    let Some(first) = providers.first() else {
        return Vec::new();
    };
    let (poem, check) = (id("practice-poem"), id("practice-check"));
    let wish = |title: &str, brief: &str, provider: &String| Wish {
        project: PRACTICE.to_owned(),
        title: title.to_owned(),
        brief: brief.to_owned(),
        provider: provider.clone(),
        after: Vec::new(),
        start_at: None,
        parallel: false,
        checks: None,
        choice: ModelChoice::default(),
    };
    let write = wish(
        "Write a poem about a giant",
        "Write four short lines about a giant with two heads that can't agree on dinner. Save them as \
        poem.txt and replace the file if it exists.",
        first,
    );
    let look = Wish {
        after: vec![poem.clone()],
        checks: Some(format!("{poem}/work")),
        ..wish(
            "Check the poem",
            "Read poem.txt. It has to have exactly four lines, and both heads have to appear. Report \
            what is wrong and change nothing.",
            providers.get(1).unwrap_or(first),
        )
    };
    vec![(poem, write), (check, look)]
}

/// Returns the names of folders that tools generate in the kind of project that `folder` holds.
fn ignored_folders(folder: &Path) -> io::Result<Vec<&'static str>> {
    let mut ignored = vec![".git", ".idea", ".vs"];
    for entry in std::fs::read_dir(folder)? {
        let name = entry?.file_name().to_string_lossy().to_lowercase();
        if name.ends_with(".uproject") {
            ignored.extend(["Binaries", "DerivedDataCache", "Intermediate", "Saved"]);
        } else if name == "cargo.toml" {
            ignored.push("target");
        } else if name == "package.json" {
            ignored.push("node_modules");
        }
    }
    Ok(ignored)
}

/// Writes `text` to `path` unless there is a file already.
fn write_new(path: &Path, text: &str) -> Result<(), SetupError> {
    if path.exists() {
        return Err(SetupError::Exists(path.to_owned()));
    }
    Ok(files::write_atomic(path, text)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that a suggested ID keeps the real name and is always valid.
    #[test]
    fn ids_come_from_folders() {
        for (folder, id) in [
            ("C:\\Projects\\LongGameName", "LongGameName"),
            ("C:\\Projects\\My  Game (new)", "My-Game-new"),
        ] {
            assert_eq!(suggest_id(Path::new(folder)), id);
        }
        assert_eq!(suggest_id(Path::new("C:\\")), "");
        let long = suggest_id(Path::new(&"x".repeat(200)));
        assert_eq!(handoff::id_problem(&long), None);
    }

    /// Checks that the written files can be read, and that nothing is ever overwritten.
    #[test]
    fn written_files_are_valid() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::new(folder.path().join("home"));
        let game = folder.path().join("Game");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join("Game.uproject"), "").unwrap();
        let choice = Choice {
            adapter: AdapterKind::Claude,
            model: Some("opus".to_owned()),
            effort: None,
        };
        let providers = BTreeMap::from([("claude".to_owned(), choice)]);
        assert!(write_settings(&home, &BTreeMap::new()).is_err());
        write_settings(&home, &providers).unwrap();
        let settings = home.settings().unwrap();
        assert_eq!(settings.machine.heavy_programs, HEAVY_PROGRAMS);
        let claude = &settings.providers["claude"];
        assert_eq!(
            (claude.model.as_deref(), &claude.program),
            (Some("opus"), &None)
        );
        assert!(matches!(
            write_settings(&home, &providers),
            Err(SetupError::Exists(_))
        ));

        add_project(&home, "Game", &game).unwrap();
        let project = home.project("Game").unwrap();
        assert_eq!(project.workspaces["code"], game);
        assert!(project.ignore.contains(&"Intermediate".to_owned()));
        assert!(matches!(
            add_project(&home, "game", &game),
            Err(SetupError::Exists(_))
        ));
        for (id, path) in [
            ("a b", game.as_path()),
            ("all", folder.path()),
            ("none", Path::new("C:\\does-not-exist")),
        ] {
            assert!(
                matches!(add_project(&home, id, path), Err(SetupError::Refused(_))),
                "{id}"
            );
        }
    }
}
