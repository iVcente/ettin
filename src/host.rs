//! The process that owns one attempt.
//!
//! It outlives the scheduler, so a restart finds either a running host or a complete record.

use crate::adapter;
use crate::claim::{self, Claim};
use crate::config::AdapterKind;
use crate::evidence;
use crate::files;
use crate::model::{CheckCommand, Ending, Workspace};
use crate::process;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

/// How often the agent process is looked at.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// How often the work of the agent is measured.
const MEASURE_INTERVAL: Duration = Duration::from_secs(1);

/// The processor time per measurement below which an agent counts as idle.
const IDLE_WORK: Duration = Duration::from_millis(100);

/// How long the last output may take after the agent ended. A leftover process can hold it open.
const OUTPUT_TIMEOUT: Duration = Duration::from_secs(5);

/// The environment variable that tells the simulated agent which attempt it belongs to.
pub const ATTEMPT_VARIABLE: &str = "ETTIN_ATTEMPT";

/// The environment variable that tells the simulated agent where the ettin program is.
pub const PROGRAM_VARIABLE: &str = "ETTIN_PROGRAM";

/// Everything a host needs to know, saved before it starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    /// The ID of the attempt.
    pub attempt: String,
    /// The number of the attempt.
    pub number: u32,
    /// The adapter that knows the agent.
    pub adapter: AdapterKind,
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
    /// The files that each check locks while it runs, so that those of other attempts take turns.
    #[serde(default)]
    pub check_locks: BTreeMap<String, Vec<PathBuf>>,
    /// The fingerprints of the read-only workspaces before the agent started.
    pub baseline: BTreeMap<String, String>,
    /// How many seconds the agent may be idle before it counts as stuck.
    pub stall_seconds: u64,
}

/// How the agent process ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Exit {
    /// It ran and ended with this code.
    Code(Option<i32>),
    /// It could not be started.
    NotStarted(String),
    /// It was not started, because its provider can't be used now.
    Refused(Ending),
    /// It was ended because it neither printed nor computed anything for this long.
    Stalled {
        /// The idle time in seconds.
        seconds: u64,
    },
}

/// Returns the file with the [`Launch`] of the attempt in `folder`.
pub fn launch_file(folder: &Path) -> PathBuf {
    folder.join("launch.json")
}

/// Returns the file with the instructions for the agent.
pub fn prompt_file(folder: &Path) -> PathBuf {
    folder.join("prompt.md")
}

/// Returns the file with the JSON schema of the result.
pub fn schema_file(folder: &Path) -> PathBuf {
    folder.join("schema.json")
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
    process::contain_children(true)?;
    let own = Claim::Host(process::current()?);
    if claim::take(folder, own)? != own {
        return Ok(());
    }
    let exit = match adapter::adapter(launch.adapter).preflight(&launch.program) {
        Ok(()) => run_agent(folder, &launch).unwrap_or_else(|error| {
            Exit::NotStarted(format!("{}: {error}", launch.program.display()))
        }),
        Err(ending) => Exit::Refused(ending),
    };
    files::write_json(&exit_file(folder), &exit)
}

/// Runs the agent until it ends or gets stuck, and the checks that it asks for in the meantime.
fn run_agent(folder: &Path, launch: &Launch) -> io::Result<Exit> {
    let (stream, errors) = (
        File::create(stream_file(folder))?,
        File::create(stderr_file(folder))?,
    );
    let lines = Arc::new(AtomicU64::new(0));
    let (checks, waits) = (folder.to_owned(), Arc::clone(&lines));
    thread::spawn(move || {
        // The agent hears nothing after a problem here, so it ends as stuck instead of unchecked.
        if let Err(error) = evidence::serve_requests(&checks, &waits) {
            tracing::warn!(%error, "Can't run checks any more.");
        }
    });
    let mut agent = adapter::command(&launch.program)
        .args(&launch.args)
        .current_dir(&launch.directory)
        .env(ATTEMPT_VARIABLE, folder)
        .env(PROGRAM_VARIABLE, std::env::current_exe()?)
        .stdin(File::open(prompt_file(folder))?)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = agent.stdout.take().expect("the output is piped");
    let stderr = agent.stderr.take().expect("the error output is piped");
    let copies = [
        copy_clean(stdout, stream, &lines),
        copy_clean(stderr, errors, &lines),
    ];
    let mut idle = IdleWatch::new(launch.stall_seconds);
    let exit = 'watch: loop {
        // Steps are counted instead of reading a clock, so a sleeping computer is not a stuck agent.
        for _ in 0..MEASURE_INTERVAL.as_millis() / POLL_INTERVAL.as_millis() {
            if let Some(status) = agent.try_wait()? {
                break 'watch Exit::Code(status.code());
            }
            thread::sleep(POLL_INTERVAL);
        }
        // Without a measurement the agent gets the benefit of the doubt.
        let work = process::job_time().unwrap_or(Duration::MAX);
        if idle.is_stuck(lines.load(Ordering::Relaxed), work) {
            agent.kill()?;
            break Exit::Stalled {
                seconds: launch.stall_seconds,
            };
        }
    };
    for copy in copies {
        let _ = copy.recv_timeout(OUTPUT_TIMEOUT);
    }
    Ok(exit)
}

/// Notices when an agent neither prints nor computes anything.
struct IdleWatch {
    /// How many idle seconds are allowed.
    limit: u64,
    /// The idle seconds in a row so far.
    idle: u64,
    /// The number of lines at the last measurement.
    lines: u64,
    /// The processor time at the last measurement.
    work: Duration,
}

impl IdleWatch {
    /// Starts watching with this many allowed idle seconds.
    fn new(limit: u64) -> Self {
        Self {
            limit,
            idle: 0,
            lines: 0,
            work: Duration::ZERO,
        }
    }

    /// Takes the measurement of one second and returns true if the agent is stuck.
    fn is_stuck(&mut self, lines: u64, work: Duration) -> bool {
        // The doubt value stays at its maximum, so it has to count as work by itself.
        let worked = work == Duration::MAX || work.saturating_sub(self.work) >= IDLE_WORK;
        if lines != self.lines || worked {
            self.idle = 0;
        } else {
            self.idle += MEASURE_INTERVAL.as_secs();
        }
        (self.lines, self.work) = (lines, work);
        self.idle >= self.limit
    }
}

/// Copies `source` to `target` without secrets on a thread of its own, and counts the lines.
///
/// The returned channel closes when everything is written.
fn copy_clean(
    source: impl Read + Send + 'static,
    mut target: File,
    lines: &Arc<AtomicU64>,
) -> Receiver<()> {
    let (done, receiver) = mpsc::channel();
    let lines = Arc::clone(lines);
    thread::spawn(move || {
        let _done = done;
        let mut source = BufReader::new(source);
        let mut line = Vec::new();
        while source
            .read_until(b'\n', &mut line)
            .is_ok_and(|size| size > 0)
        {
            lines.fetch_add(1, Ordering::Relaxed);
            let clean = files::clean_line(String::from_utf8_lossy(&line).trim_end());
            // A full disk must not block the agent. The missing output shows up in the verdict.
            let _ = writeln!(target, "{clean}");
            line.clear();
        }
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that output and work both keep an agent alive, and that silence adds up.
    #[test]
    fn only_silence_is_stuck() {
        let mut watch = IdleWatch::new(3);
        let second = Duration::from_secs(1);
        assert!(!watch.is_stuck(0, second));
        assert!(!watch.is_stuck(0, second) && !watch.is_stuck(0, second));
        // A new line starts the count again, and so does work.
        assert!(!watch.is_stuck(1, second));
        assert!(!watch.is_stuck(1, second) && !watch.is_stuck(1, second));
        assert!(!watch.is_stuck(1, second * 2));
        assert!(!watch.is_stuck(1, second * 2) && !watch.is_stuck(1, second * 2));
        assert!(watch.is_stuck(1, second * 2));
        assert!((0..9).all(|_| !IdleWatch::new(1).is_stuck(0, Duration::MAX)));
    }
}
