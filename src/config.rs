//! The settings of the scheduler and of each project.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A problem with a settings file.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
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
    /// The program to run. It has to be a real executable, not a script that starts one.
    pub program: PathBuf,
    /// The model to use instead of the usual one of the program.
    pub model: Option<String>,
    /// The reasoning effort to use instead of the usual one of the program.
    pub effort: Option<String>,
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

/// A project, read from `projects/<id>.toml`.
///
/// A handoff can only name what is listed here, so submitting one never widens access.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    /// The folders that tasks may use, by name.
    pub workspaces: BTreeMap<String, PathBuf>,
    /// Names of generated folders that don't count as changes.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// The commands that produce evidence, by name.
    #[serde(default)]
    pub checks: BTreeMap<String, crate::model::CheckCommand>,
}

/// The folder that holds the settings, the database and the files of every attempt.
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

    /// Returns the usual place, `Ettin` in the local application data of the user.
    pub fn usual() -> Option<Self> {
        let data = std::env::var_os("LOCALAPPDATA")?;
        Some(Self(PathBuf::from(data).join("Ettin")))
    }

    /// Returns the folder itself.
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Returns the database file.
    pub fn database(&self) -> PathBuf {
        self.0.join("ettin.db")
    }

    /// Returns the file that the running scheduler keeps locked.
    pub fn lock(&self) -> PathBuf {
        self.0.join("scheduler.lock")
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

    /// Returns the folder of the attempt with `id`.
    pub fn attempt(&self, id: &str) -> PathBuf {
        self.0.join("attempts").join(id)
    }

    /// Returns the file that holds the latest report of `run`.
    pub fn report(&self, run: &str) -> PathBuf {
        self.0.join("reports").join(format!("{run}.md"))
    }

    /// Reads the installation settings. A missing file means the defaults.
    ///
    /// # Errors
    ///
    /// Returns an error if the file exists but can't be read or isn't valid.
    pub fn settings(&self) -> Result<Settings, ConfigError> {
        let path = self.0.join("config.toml");
        if !path.exists() {
            return Ok(Settings::default());
        }
        read_toml(path)
    }

    /// Reads the project called `id`, which has to be a valid ID.
    ///
    /// # Errors
    ///
    /// Returns an error if the file is missing or isn't valid.
    pub fn project(&self, id: &str) -> Result<Project, ConfigError> {
        read_toml(self.0.join("projects").join(format!("{id}.toml")))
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
