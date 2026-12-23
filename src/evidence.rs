//! Checks that produce evidence, and the comparison of a claimed result with that evidence.

use crate::files;
use crate::host::{self, Launch};
use crate::model::{Access, ClaimedStatus, TaskSpec, WorkerResult};
use crate::process;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The outcome of one check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRecord {
    /// The name of the check.
    pub check: String,
    /// Whether the command ended with code zero.
    pub success: bool,
    /// The exit code.
    pub exit_code: Option<i32>,
    /// When it started.
    pub started_at: Timestamp,
    /// When it ended.
    pub ended_at: Timestamp,
    /// The fingerprints of all workspaces of the task right before the command ran.
    pub inputs: BTreeMap<String, String>,
}

/// Returns the folder with the check records of the attempt in `folder`.
fn checks_folder(folder: &Path) -> PathBuf {
    folder.join("checks")
}

/// Runs the check called `name` for the attempt in `folder` and records the outcome.
///
/// Returns the record and the file with the output of the command.
///
/// The command comes from the approved plan, so an agent can't choose what counts as evidence.
///
/// # Errors
///
/// Returns an error if the task has no such check, or it can't be run or recorded.
pub fn run_check(folder: &Path, name: &str) -> io::Result<(CheckRecord, PathBuf)> {
    let launch: Launch = files::read_json(&host::launch_file(folder))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the attempt has no launch file"))?;
    let unknown = || {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("the task has no check '{name}'"),
        )
    };
    let command = launch.checks.get(name).ok_or_else(unknown)?;
    let workspace = launch
        .workspaces
        .iter()
        .find(|workspace| workspace.name == command.workspace);
    let workspace = workspace.ok_or_else(unknown)?;
    let mut inputs = BTreeMap::new();
    for workspace in &launch.workspaces {
        inputs.insert(workspace.name.clone(), files::fingerprint(workspace)?);
    }
    let records = checks_folder(folder);
    fs::create_dir_all(&records)?;
    let started_at = Timestamp::now();
    let prefix = format!(
        "{:020}-{}-{name}",
        started_at.as_nanosecond(),
        std::process::id()
    );
    let output = records.join(format!("{prefix}.log"));
    let log = File::create(&output)?;
    let status = Command::new(&command.program)
        .args(&command.args)
        .current_dir(&workspace.path)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .creation_flags(process::CREATE_NO_WINDOW)
        .status()?;
    let record = CheckRecord {
        check: name.to_owned(),
        success: status.success(),
        exit_code: status.code(),
        started_at,
        ended_at: Timestamp::now(),
        inputs,
    };
    files::write_json(&records.join(format!("{prefix}.json")), &record)?;
    Ok((record, output))
}

/// Returns the reasons why `result` can't be accepted for the attempt in `folder`.
///
/// Read-only workspaces always have to be untouched. Criteria and checks only matter when the agent
/// claims to be done.
///
/// # Errors
///
/// Returns an error if a workspace or a record can't be read.
pub fn gaps(
    folder: &Path,
    spec: &TaskSpec,
    launch: &Launch,
    result: &WorkerResult,
) -> io::Result<Vec<String>> {
    let mut gaps = Vec::new();
    let mut current = BTreeMap::new();
    for workspace in &spec.workspaces {
        let now = files::fingerprint(workspace)?;
        if workspace.access == Access::Read && launch.baseline.get(&workspace.name) != Some(&now) {
            gaps.push(format!(
                "The read-only workspace '{}' changed during the task.",
                workspace.name
            ));
        }
        current.insert(workspace.name.clone(), now);
    }
    if result.task != spec.id {
        gaps.push(format!("The result is for the task '{}'.", result.task));
    }
    if result.status != ClaimedStatus::Done {
        return Ok(gaps);
    }
    for criterion in &spec.criteria {
        let answer = result
            .acceptance
            .iter()
            .rev()
            .find(|entry| entry.id == *criterion);
        if !answer.is_some_and(|entry| entry.met && !entry.evidence.trim().is_empty()) {
            gaps.push(format!(
                "The criterion '{criterion}' is not met or has no evidence."
            ));
        }
    }
    let latest = latest_records(folder)?;
    for name in spec.checks.keys() {
        match latest.get(name) {
            None => gaps.push(format!("The check '{name}' was not run.")),
            Some(record) if !record.success => {
                gaps.push(format!("The last check '{name}' failed."))
            }
            Some(record) if record.inputs != current => {
                gaps.push(format!("Files changed after the last check '{name}'."));
            }
            Some(_) => {}
        }
    }
    Ok(gaps)
}

/// Returns the latest record of every check in the attempt folder.
fn latest_records(folder: &Path) -> io::Result<BTreeMap<String, CheckRecord>> {
    let mut latest: BTreeMap<String, CheckRecord> = BTreeMap::new();
    for record in records(folder)? {
        latest.insert(record.check.clone(), record);
    }
    Ok(latest)
}

/// Returns all check records of the attempt in `folder`, oldest first.
///
/// # Errors
///
/// Returns an error if a record can't be read.
pub fn records(folder: &Path) -> io::Result<Vec<CheckRecord>> {
    let mut records = Vec::new();
    let entries = match fs::read_dir(checks_folder(folder)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(records),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        records.extend(files::read_json::<CheckRecord>(&path)?);
    }
    records.sort_by_key(|record| record.started_at);
    Ok(records)
}
