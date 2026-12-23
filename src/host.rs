//! The process that owns one attempt.
//!
//! It outlives the scheduler, so a restart finds either a running host or a complete record.

use crate::claim::{self, Claim};
use crate::files;
use crate::model::{CheckCommand, Workspace};
use crate::process;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The environment variable that tells an agent and its tools which attempt they belong to.
pub const ATTEMPT_VARIABLE: &str = "ETTIN_ATTEMPT";

/// The environment variable that holds the path of the Ettin program, for calling its checks.
pub const PROGRAM_VARIABLE: &str = "ETTIN_PROGRAM";

/// Everything a host needs to know, saved before it starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    /// The ID of the attempt.
    pub attempt: String,
    /// The number of the attempt.
    pub number: u32,
    /// The agent program.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<String>,
    /// The folder it starts in.
    pub directory: PathBuf,
    /// The workspaces of the task.
    pub workspaces: Vec<Workspace>,
    /// The checks the agent may run.
    pub checks: BTreeMap<String, CheckCommand>,
    /// The fingerprints of the read-only workspaces before the agent started.
    pub baseline: BTreeMap<String, String>,
}

/// How the agent process ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Exit {
    /// It ran and ended with this code.
    Code(Option<i32>),
    /// It could not be started.
    NotStarted(String),
}

/// Returns the file with the [`Launch`] of the attempt in `folder`.
pub fn launch_file(folder: &Path) -> PathBuf {
    folder.join("launch.json")
}

/// Returns the file with the instructions for the agent.
pub fn prompt_file(folder: &Path) -> PathBuf {
    folder.join("prompt.md")
}

/// Returns the file that receives the output of the agent.
pub fn stream_file(folder: &Path) -> PathBuf {
    folder.join("stream.jsonl")
}

/// Returns the file that receives the error output of the agent.
pub fn stderr_file(folder: &Path) -> PathBuf {
    folder.join("stderr.txt")
}

/// Returns the file with the [`Exit`] of the agent.
pub fn exit_file(folder: &Path) -> PathBuf {
    folder.join("exit.json")
}

/// Claims the attempt in `folder`, runs its agent and records how it ended.
///
/// Does nothing if the scheduler withdrew the attempt in the meantime.
///
/// # Errors
///
/// Returns an error if the attempt can't be read or claimed, or its end can't be recorded.
pub fn run(folder: &Path) -> io::Result<()> {
    let launch: Launch = files::read_json(&launch_file(folder))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the attempt has no launch file"))?;
    process::contain_children()?;
    let own = Claim::Host(process::current()?);
    if claim::take(folder, own)? != own {
        return Ok(());
    }
    let exit = match run_agent(folder, &launch) {
        Ok(code) => Exit::Code(code),
        Err(error) => Exit::NotStarted(format!("{}: {error}", launch.program.display())),
    };
    files::write_json(&exit_file(folder), &exit)
}

/// Runs the agent to its end and returns its exit code.
fn run_agent(folder: &Path, launch: &Launch) -> io::Result<Option<i32>> {
    let status = Command::new(&launch.program)
        .args(&launch.args)
        .current_dir(&launch.directory)
        .env(ATTEMPT_VARIABLE, folder)
        .env(PROGRAM_VARIABLE, std::env::current_exe()?)
        .stdin(File::open(prompt_file(folder))?)
        .stdout(File::create(stream_file(folder))?)
        .stderr(File::create(stderr_file(folder))?)
        .creation_flags(process::CREATE_NO_WINDOW)
        .status()?;
    Ok(status.code())
}
