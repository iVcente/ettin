//! The settings of the scheduler and of each project.

use crate::model::ModelChoice;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// A problem with a settings file.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The folder of the project has another spelling, which Windows treats as the same.
    #[error("the project is spelled '{0}'")]
    Spelling(String),
    /// The file can't be read.
    #[error("can't read {path}")]
    Read {
        /// The file.
        path: PathBuf,
        /// The cause.
        source: std::io::Error,
    },
    /// The file isn't valid.
    #[error("{path} is not valid: {source}")]
    Parse {
        /// The file.
        path: PathBuf,
        /// The cause.
        source: Box<toml::de::Error>,
    },
}

/// The settings of the whole installation, read from `config.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// The waiting times and limits.
    pub limits: Limits,
    /// What the scheduler should know about the machine.
    pub machine: MachineSettings,
    /// The providers that tasks can name.
    pub providers: BTreeMap<String, Provider>,
}

/// What a person chose in the settings of the dashboard, saved in `preferences.toml`.
///
/// They have a file of their own, because `config.toml` is written by hand and may have comments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// Whether closing the window leaves the dashboard next to the clock.
    pub keep_in_tray: bool,
    /// Whether the computer stays awake while there is work.
    pub keep_awake: bool,
    /// Whether agent programs get a skill that tells them about ettin.
    pub introduce_to_agents: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            keep_in_tray: false,
            keep_awake: true,
            introduce_to_agents: true,
        }
    }
}

/// What the scheduler should know about the machine it shares with a person.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MachineSettings {
    /// The file names of programs that need the machine as much as a heavy task, such as an editor.
    ///
    /// While one of them runs, no heavy or quiet task starts.
    pub heavy_programs: Vec<String>,
}

/// The waiting times and limits of the scheduler.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    /// The time added to a reported usage reset, which is only the earliest possible moment.
    pub quota_margin_minutes: u32,
    /// The waits after a usage limit without a reported reset. The last one repeats.
    pub quota_backoff_minutes: Vec<u32>,
    /// The usage limits in a row after which a person has to look.
    pub quota_strikes: u32,
    /// The waits after temporary service errors. When they run out, the error counts as a failure.
    pub transient_backoff_minutes: Vec<u32>,
    /// The longest time one attempt may take.
    pub attempt_minutes: u32,
    /// How long an agent may neither print nor compute anything before it counts as stuck.
    pub stall_minutes: u32,
    /// The retries a client may request per task.
    pub retries: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            quota_margin_minutes: 5,
            quota_backoff_minutes: vec![30, 60, 120],
            quota_strikes: 6,
            transient_backoff_minutes: vec![5, 15, 30],
            attempt_minutes: 210,
            stall_minutes: 30,
            retries: 3,
        }
    }
}

/// How to reach a provider.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    /// The adapter that knows its command line and output.
    pub adapter: AdapterKind,
    /// The program to run instead of the one that ettin finds by itself.
    ///
    /// It has to be a real executable, not a script that starts one.
    pub program: Option<PathBuf>,
    /// The default model of tasks, or `None` for what the program itself is set to.
    pub model: Option<String>,
    /// The default reasoning effort of tasks, or `None` for what the program itself is set to.
    pub effort: Option<String>,
}

impl Provider {
    /// Returns the model that tasks get unless the handoff or a person says otherwise.
    pub fn default_choice(&self) -> ModelChoice {
        ModelChoice {
            model: self.model.clone(),
            effort: self.effort.clone(),
        }
    }
}

/// The adapters built into this version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AdapterKind {
    /// Claude Code.
    Claude,
    /// The Codex command line.
    Codex,
    /// The simulated agent used by the tests.
    Fake,
}

/// A project, read from `projects/<id>/project.toml`.
///
/// A handoff can only name what is listed here, so submitting one never widens access.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    /// The folders that tasks may use, by name.
    pub workspaces: BTreeMap<String, PathBuf>,
    /// The files, or folders with files, that handoffs can ask for, by name.
    #[serde(default)]
    pub documents: BTreeMap<String, PathBuf>,
    /// Names of generated folders that don't count as changes.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// The commands that produce evidence, by name.
    #[serde(default)]
    pub checks: BTreeMap<String, crate::model::CheckCommand>,
}

/// The folder that holds everything: the settings, the database and one folder per project.
///
/// The folder of a project has its settings and the files of all its runs.
#[derive(Debug, Clone)]
pub struct Home(PathBuf);

impl Home {
    /// Uses `path` as the home folder.
    ///
    /// A relative path is resolved right away, because agents run in other folders.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        Self(std::path::absolute(&path).unwrap_or(path))
    }

    /// Returns the usual place, the folder `ettin` in the local application data of the user.
    pub fn usual() -> Option<Self> {
        let data = std::env::var_os("LOCALAPPDATA")?;
        Some(Self(PathBuf::from(data).join("ettin")))
    }

    /// Returns the folder itself.
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Returns the folder with the installed programs.
    pub fn app(&self) -> PathBuf {
        self.0.join("app")
    }

    /// Returns the file with the settings of the whole installation.
    pub fn settings_file(&self) -> PathBuf {
        self.0.join("config.toml")
    }

    /// Returns the file with the choices from the dashboard.
    pub fn preferences_file(&self) -> PathBuf {
        self.0.join("preferences.toml")
    }

    /// Reads the choices from the dashboard. A missing file means the defaults.
    ///
    /// # Errors
    ///
    /// Returns an error if the file exists but can't be read or isn't valid.
    pub fn preferences(&self) -> Result<Preferences, ConfigError> {
        let path = self.preferences_file();
        if !path.exists() {
            return Ok(Preferences::default());
        }
        read_toml(path)
    }

    /// Returns the IDs of all projects in alphabetical order.
    pub fn projects(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.0.join("projects"));
        let names = entries.into_iter().flatten().flatten();
        let names = names.map(|entry| entry.file_name().to_string_lossy().into_owned());
        let mut ids: Vec<String> = names.filter(|id| self.project_file(id).exists()).collect();
        ids.sort();
        ids
    }

    /// Returns the file with the settings of `project`.
    pub fn project_file(&self, project: &str) -> PathBuf {
        self.project_folder(project).join("project.toml")
    }

    /// Returns true if `path` contains this folder or is part of it.
    pub fn overlaps(&self, path: &Path) -> bool {
        let full = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let (home, path) = (full(&self.0), full(path));
        path.starts_with(&home) || home.starts_with(&path)
    }

    /// Returns the database file.
    pub fn database(&self) -> PathBuf {
        self.0.join("ettin.db")
    }

    /// Returns the file that the running scheduler keeps locked.
    pub fn lock(&self) -> PathBuf {
        self.0.join("scheduler.lock")
    }

    /// Returns the file that a check locks while no other one may use the thing called `name`.
    pub fn check_lock(&self, name: &str) -> PathBuf {
        self.0.join("locks").join(format!("{name}.lock"))
    }

    /// Returns the log file of the scheduler.
    pub fn log(&self) -> PathBuf {
        self.0.join("scheduler.log")
    }

    /// Returns the program of the dashboard that belongs to the `ettin` executable `program`.
    ///
    /// Both are always installed side by side.
    pub fn dashboard_of(program: &Path) -> PathBuf {
        program.with_file_name("ettin-ui.exe")
    }

    /// Returns the folder with everything about the project called `project`.
    fn project_folder(&self, project: &str) -> PathBuf {
        self.0.join("projects").join(project)
    }

    /// Moves everything about `project` to the folder `removed`, next to earlier ones of that name.
    ///
    /// # Errors
    ///
    /// Returns an error if the files can't be moved. It is fine if there are none.
    pub fn set_aside(&self, project: &str) -> io::Result<()> {
        let removed = self.0.join("removed");
        std::fs::create_dir_all(&removed)?;
        let mut target = removed.join(project);
        let mut number = 1;
        while target.exists() {
            number += 1;
            target = removed.join(format!("{project}-{number}"));
        }
        match std::fs::rename(self.project_folder(project), target) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Returns the folder with everything about a run of `project`.
    pub fn run(&self, project: &str, run: &str) -> PathBuf {
        self.project_folder(project).join("runs").join(run)
    }

    /// Returns the folder of the attempt with `id`, whose run belongs to `project`.
    pub fn attempt(&self, project: &str, id: &str) -> PathBuf {
        let (run, attempt) = id.split_once('/').unwrap_or((id, ""));
        self.run(project, run).join("tasks").join(attempt)
    }

    /// Returns the file that holds the latest report of a run.
    pub fn report(&self, project: &str, run: &str) -> PathBuf {
        self.run(project, run).join("report.md")
    }

    /// Returns the file with the handoff of a run as it was submitted.
    pub fn handoff(&self, project: &str, run: &str) -> PathBuf {
        self.run(project, run).join("handoff.toml")
    }

    /// Returns the folder with the copies of the documents of a run.
    pub fn documents(&self, project: &str, run: &str) -> PathBuf {
        self.run(project, run).join("documents")
    }

    /// Reads the installation settings. A missing file means the defaults.
    ///
    /// # Errors
    ///
    /// Returns an error if the file exists but can't be read or isn't valid.
    pub fn settings(&self) -> Result<Settings, ConfigError> {
        let path = self.settings_file();
        if !path.exists() {
            return Ok(Settings::default());
        }
        read_toml(path)
    }

    /// Reads the project called `id`, which has to be a valid ID.
    ///
    /// # Errors
    ///
    /// Returns an error if the file is missing or isn't valid, or the spelling differs.
    pub fn project(&self, id: &str) -> Result<Project, ConfigError> {
        let folder = self.project_folder(id);
        let project = read_toml(self.project_file(id))?;
        // Otherwise 'game' and 'Game' would share a folder but look like two projects.
        let full = std::fs::canonicalize(&folder).unwrap_or(folder);
        match full.file_name().map(|name| name.to_string_lossy()) {
            Some(name) if name != id => Err(ConfigError::Spelling(name.into_owned())),
            _ => Ok(project),
        }
    }
}

/// Reads the TOML file at `path`.
fn read_toml<T: serde::de::DeserializeOwned>(path: PathBuf) -> Result<T, ConfigError> {
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(source) => return Err(ConfigError::Read { path, source }),
    };
    toml::from_str(&text).map_err(|source| ConfigError::Parse {
        path,
        source: Box::new(source),
    })
}
