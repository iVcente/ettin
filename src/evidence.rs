//! Checks that produce evidence, and the comparison of a claimed result with that evidence.

use crate::claim::{self, Claim};
use crate::files;
use crate::host::{self, Launch};
use crate::model::{Access, ClaimedStatus, TaskSpec, WorkerResult, Workspace};
use crate::process;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, TryLockError};
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

/// How often both sides look for requests and answers.
const REQUEST_INTERVAL: Duration = Duration::from_millis(100);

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
    /// The same right after it ended. What changed in between is output of the check, not work.
    #[serde(default)]
    pub outputs: BTreeMap<String, String>,
}

/// Returns the folder with the check records of the attempt in `folder`.
fn checks_folder(folder: &Path) -> PathBuf {
    folder.join("checks")
}

/// The answer of the host to a request for a check.
type Answer = Result<(CheckRecord, PathBuf), String>;

/// Returns the folder where the tool server leaves requests for the host.
fn requests_folder(folder: &Path) -> PathBuf {
    folder.join("requests")
}

/// Asks the host of the attempt in `folder` to run the check called `name` and waits for the outcome.
///
/// Returns the same as `run_check()`. The host runs it, because agents can lock the programs they
/// start into a job that shared services like Unreal's cache server can't leave.
///
/// # Errors
///
/// Returns an error if the check couldn't run or the host is gone.
pub fn request_check(folder: &Path, name: &str) -> io::Result<(CheckRecord, PathBuf)> {
    let requests = requests_folder(folder);
    let stamp = Timestamp::now().as_nanosecond();
    let id = format!("{stamp:020}-{}", std::process::id());
    let answer = requests.join(format!("{id}.answer"));
    files::write_json(&requests.join(format!("{id}.request")), &name)?;
    loop {
        if let Some(answer) = files::read_json::<Answer>(&answer)? {
            return answer.map_err(io::Error::other);
        }
        match claim::read(folder)? {
            Some(Claim::Host(host)) if process::is_alive(host) => thread::sleep(REQUEST_INTERVAL),
            _ => return Err(io::Error::other("the attempt is over")),
        }
    }
}

/// Runs the checks that are requested for the attempt in `folder`, one after the other, forever.
///
/// It counts up `alive` while a check waits for those of other attempts.
///
/// # Errors
///
/// Returns an error if a request can't be read or answered.
pub fn serve_requests(folder: &Path, alive: &AtomicU64) -> io::Result<()> {
    let requests = requests_folder(folder);
    fs::create_dir_all(&requests)?;
    loop {
        for entry in fs::read_dir(&requests)? {
            let request = entry?.path();
            let answer = request.with_extension("answer");
            if request.extension().is_none_or(|kind| kind != "request") || answer.exists() {
                continue;
            }
            if let Some(name) = files::read_json::<String>(&request)? {
                let outcome = run_check(folder, &name, alive);
                let outcome: Answer = outcome.map_err(|error| error.to_string());
                files::write_json(&answer, &outcome)?;
            }
        }
        thread::sleep(REQUEST_INTERVAL);
    }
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
fn run_check(folder: &Path, name: &str, alive: &AtomicU64) -> io::Result<(CheckRecord, PathBuf)> {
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
    // Two builds at once would slow each other down, or fail in the same folder.
    let locks = launch.check_locks.get(name).into_iter().flatten();
    let _turns = locks
        .map(|lock| take_turn(lock, alive))
        .collect::<io::Result<Vec<File>>>()?;
    let inputs = fingerprints(&launch.workspaces)?;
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
        outputs: fingerprints(&launch.workspaces)?,
    };
    files::write_json(&records.join(format!("{prefix}.json")), &record)?;
    Ok((record, output))
}

/// Waits until no other check holds `lock`, and holds it until the returned file is closed.
fn take_turn(lock: &Path, alive: &AtomicU64) -> io::Result<File> {
    if let Some(folder) = lock.parent() {
        fs::create_dir_all(folder)?;
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock)?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => {
                // An agent that waits here is not stuck.
                alive.fetch_add(1, Ordering::Relaxed);
                thread::sleep(REQUEST_INTERVAL);
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

/// Returns the fingerprint of each workspace by its name.
fn fingerprints(workspaces: &[Workspace]) -> io::Result<BTreeMap<String, String>> {
    let entry =
        |workspace: &Workspace| Ok((workspace.name.clone(), files::fingerprint(workspace)?));
    workspaces.iter().map(entry).collect()
}

/// Returns true if only the checks in `later` changed the workspace `name` between `start` and `end`.
///
/// The checks run one after the other, so whatever changed outside of them was the agent.
fn is_untouched(
    name: &str,
    start: &BTreeMap<String, String>,
    later: &[CheckRecord],
    end: &BTreeMap<String, String>,
) -> bool {
    let mut known = start.get(name);
    for record in later {
        if record.inputs.get(name) != known {
            return false;
        }
        known = record.outputs.get(name);
    }
    known == end.get(name)
}

/// Returns the reasons why `result` can't be accepted for the attempt in `folder`.
///
/// Read-only workspaces always have to be untouched, except by checks. Criteria and checks only
/// matter when the agent claims to be done, and not when it rejects the work of another task.
///
/// Nobody can tell who changed a file in the `shared` workspaces, which other runs used at the same
/// time. So changes there are no reason, and a check counts as it was when it ran.
///
/// # Errors
///
/// Returns an error if a workspace or a record can't be read.
pub fn gaps(
    folder: &Path,
    spec: &TaskSpec,
    launch: &Launch,
    result: &WorkerResult,
    shared: &BTreeSet<String>,
) -> io::Result<Vec<String>> {
    let mut gaps = Vec::new();
    let current = fingerprints(&spec.workspaces)?;
    let records = records(folder)?;
    for workspace in &spec.workspaces {
        let name = &workspace.name;
        if workspace.access == Access::Read
            && !shared.contains(name)
            && !is_untouched(name, &launch.baseline, &records, &current)
        {
            gaps.push(format!(
                "The read-only workspace '{name}' changed during the task."
            ));
        }
    }
    if result.status != ClaimedStatus::Done || result.is_rejection(spec) {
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
    for name in spec.checks.keys() {
        let Some(index) = records.iter().rposition(|record| record.check == *name) else {
            gaps.push(format!("The check '{name}' was not run."));
            continue;
        };
        let (record, later) = (&records[index], &records[index + 1..]);
        let is_fresh = |workspace: &Workspace| {
            let name = &workspace.name;
            shared.contains(name) || is_untouched(name, &record.outputs, later, &current)
        };
        if !record.success {
            gaps.push(format!("The last check '{name}' failed."));
        } else if !spec.workspaces.iter().all(is_fresh) {
            gaps.push(format!("Files changed after the last check '{name}'."));
        }
    }
    Ok(gaps)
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
