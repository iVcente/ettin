//! The conversation between clients and the scheduler.
//!
//! A client connects to a named pipe, sends one request as a line of JSON and gets one line back.

use crate::config::Home;
use crate::engine::Arrangement;
use crate::files;
use crate::model::{Attempt, ModelChoice};
use crate::process;
use crate::report::RunView;
use interprocess::local_socket::{GenericNamespaced, ListenerOptions, Name, Stream, prelude::*};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

/// The largest request, which leaves plenty of room for handoffs.
const MAX_REQUEST_BYTES: u64 = 4 * 1024 * 1024;

/// What a client can ask for.
///
/// Everyone may send these, except those that decide which runs may start. Only the dashboard can.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "request")]
pub enum Request {
    /// Add a handoff that waits for approval.
    Submit {
        /// The handoff as TOML.
        text: String,
        /// Who submits it.
        by: String,
    },
    /// Add several handoffs at once, or none of them if one is refused.
    SubmitAll {
        /// The handoffs as TOML, in any order.
        texts: Vec<String>,
        /// Who submits them.
        by: String,
    },
    /// Check handoffs like [`Request::SubmitAll`] without adding them.
    Check {
        /// The handoffs as TOML, in any order.
        texts: Vec<String>,
    },
    /// List all runs.
    List,
    /// Show one run.
    Show {
        /// The run.
        run: String,
    },
    /// Get the morning report of a run.
    Report {
        /// The run.
        run: String,
    },
    /// Show one attempt.
    Attempt {
        /// The ID, such as `run/task/1`.
        id: String,
    },
    /// Start no new work of a run.
    Pause {
        /// The run.
        run: String,
        /// Whether everything behind it in its row waits too.
        #[serde(default)]
        row: bool,
    },
    /// Continue a paused run.
    Resume {
        /// The run.
        run: String,
    },
    /// Try a partial or blocked task again.
    Retry {
        /// The run.
        run: String,
        /// The task.
        task: String,
        /// What the agent should know, such as the decision it asked for.
        #[serde(default)]
        answer: Option<String>,
    },
    /// End a run for good, together with its current attempts.
    Cancel {
        /// The run.
        run: String,
    },
    /// Use a halted or paused provider again.
    ResumeProvider {
        /// The provider.
        provider: String,
    },
    /// Finish the current attempts and end the scheduler.
    Drain,
    /// End the current attempts and the scheduler. The work goes on later. Refused like an approval.
    Shutdown,
    /// Ask how the scheduler itself is doing.
    Status,
    /// Allow a run to start. Refused unless the dashboard sends it.
    Approve {
        /// The run.
        run: String,
        /// The digest of the plan that the person saw.
        digest: String,
        /// The models of tasks for which the handoff leaves them open.
        #[serde(default)]
        choices: BTreeMap<String, ModelChoice>,
    },
    /// Take the work of a partial or blocked task as it is. Refused like an approval.
    Accept {
        /// The run.
        run: String,
        /// The task.
        task: String,
    },
    /// Decide whether a run works next to others. Refused like an approval.
    SetParallel {
        /// The run.
        run: String,
        /// Whether it does.
        parallel: bool,
    },
    /// Submit a handoff, give it a place and approve it. Refused like an approval.
    Add {
        /// The handoff as TOML.
        text: String,
        /// Its place, in which an empty ID stands for the new run.
        place: Arrangement,
    },
    /// Change what a run waits for. Refused like an approval.
    Arrange {
        /// The run.
        run: String,
        /// Who does its current task from now on, or `None` to keep that.
        #[serde(default)]
        provider: Option<String>,
        /// Its new place.
        place: Arrangement,
    },
    /// Change the title and the instructions of a run that wasn't started. Refused like an approval.
    Revise {
        /// The run.
        run: String,
        /// The new title.
        title: String,
        /// The new instructions.
        brief: String,
        /// The new choice of a model, or `None` to keep it.
        #[serde(default)]
        choice: Option<ModelChoice>,
    },
    /// Give a task that isn't done to another provider. Refused like an approval.
    HandOver {
        /// The run.
        run: String,
        /// The task.
        task: String,
        /// The provider.
        provider: String,
    },
    /// Decide whether new runs of a project start by themselves. Refused like an approval.
    SetAutomatic {
        /// The project.
        project: String,
        /// Whether they do.
        automatic: bool,
    },
    /// Start or stop a project. Refused like an approval.
    SetStopped {
        /// The project.
        project: String,
        /// Whether nothing new of it starts.
        stopped: bool,
    },
    /// Put a project into a group. Refused like an approval.
    SetGroup {
        /// The project.
        project: String,
        /// The group, or `None` to take it out.
        group: Option<String>,
    },
    /// Remove a project with its whole history. Refused like an approval.
    RemoveProject {
        /// The project.
        project: String,
    },
}

impl Request {
    /// Returns true if only a person may ask for this, which means the dashboard.
    fn needs_person(&self) -> bool {
        matches!(
            self,
            Self::Approve { .. }
                | Self::Accept { .. }
                | Self::Add { .. }
                | Self::Arrange { .. }
                | Self::SetParallel { .. }
                | Self::Revise { .. }
                | Self::HandOver { .. }
                | Self::SetAutomatic { .. }
                | Self::SetStopped { .. }
                | Self::SetGroup { .. }
                | Self::RemoveProject { .. }
                | Self::Shutdown
        )
    }
}

/// Why a request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    /// The handoff or the request isn't valid.
    Refused,
    /// The named thing doesn't exist.
    NotFound,
    /// The request doesn't fit the current state.
    Conflict,
    /// This client may not ask for that.
    Forbidden,
}

/// The answer to a [`Request`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "reply")]
pub enum Reply {
    /// A handoff was accepted.
    Submitted {
        /// False if the same handoff was already there.
        created: bool,
        /// The run.
        run: RunView,
    },
    /// Several handoffs were accepted, or found to be valid.
    Batch {
        /// The IDs of the runs that are new.
        created: Vec<String>,
        /// All runs of the batch in an order that respects what they wait for.
        runs: Vec<RunView>,
    },
    /// All runs.
    Runs {
        /// The runs.
        runs: Vec<RunView>,
    },
    /// One run.
    Run {
        /// The run.
        run: RunView,
    },
    /// A report.
    Report {
        /// The report as Markdown.
        text: String,
    },
    /// One attempt.
    Attempt {
        /// The attempt.
        attempt: Box<Attempt>,
    },
    /// The scheduler is running.
    Status {
        /// Its process ID.
        pid: u32,
        /// Whether it ends after the current attempts.
        draining: bool,
    },
    /// The request was carried out.
    Done {
        /// What happened.
        message: String,
    },
    /// The request failed.
    Error {
        /// The kind of problem.
        code: ErrorCode,
        /// What went wrong.
        message: String,
    },
}

impl Reply {
    /// Creates an error reply.
    pub fn error(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Error {
            code,
            message: message.into(),
        }
    }
}

/// A request together with the way to answer it.
#[derive(Debug)]
pub struct Call {
    /// What the client wants.
    pub request: Request,
    /// Where the answer goes.
    pub reply: Sender<Reply>,
}

/// Returns a name for `purpose` that no other home folder shares.
///
/// # Errors
///
/// Returns an error if the folder doesn't exist.
pub fn name(home: &Home, purpose: &str) -> io::Result<String> {
    let path = std::fs::canonicalize(home.path())?;
    let digest = files::hex(&Sha256::digest(path.to_string_lossy().to_lowercase()));
    let dash = if purpose.is_empty() { "" } else { "-" };
    Ok(format!("ettin{dash}{purpose}-{}", &digest[..16]))
}

/// Returns the pipe name of `home`. Different home folders never share a pipe.
fn pipe_name(home: &Home) -> io::Result<Name<'static>> {
    name(home, "")?.to_ns_name::<GenericNamespaced>()
}

/// Starts to accept clients in the background and returns the requests they send.
///
/// Decisions of a person are only passed on when they come from a process that runs the program `dashboard`.
///
/// # Errors
///
/// Returns an error if the pipe can't be created.
pub fn listen(home: &Home, dashboard: PathBuf) -> io::Result<Receiver<Call>> {
    let listener = ListenerOptions::new()
        .name(pipe_name(home)?)
        .create_sync()?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for connection in listener.incoming() {
            match connection {
                Ok(stream) => {
                    // A client that never sends anything only blocks its own thread.
                    let (sender, dashboard) = (sender.clone(), dashboard.clone());
                    thread::spawn(move || {
                        if let Err(error) = serve(stream, &sender, &dashboard) {
                            tracing::debug!(%error, "A client connection failed.");
                        }
                    });
                }
                Err(error) => tracing::warn!(%error, "Could not accept a client."),
            }
        }
    });
    Ok(receiver)
}

/// Reads one request from `stream`, passes it on and sends the answer back.
fn serve(stream: Stream, calls: &Sender<Call>, dashboard: &Path) -> io::Result<()> {
    let trusted = runs_program(&stream, dashboard);
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .by_ref()
        .take(MAX_REQUEST_BYTES)
        .read_line(&mut line)?;
    let reply = match serde_json::from_str::<Request>(&line) {
        Ok(request) if request.needs_person() && !trusted => Reply::error(
            ErrorCode::Forbidden,
            "only a person can decide this, in the ettin window",
        ),
        Ok(request) => {
            let (sender, receiver) = mpsc::channel();
            let gone = |_| io::Error::new(io::ErrorKind::BrokenPipe, "the scheduler is ending");
            calls
                .send(Call {
                    request,
                    reply: sender,
                })
                .map_err(|_| gone(mpsc::RecvError))?;
            receiver.recv().map_err(gone)?
        }
        Err(error) => Reply::error(
            ErrorCode::Refused,
            format!("the request is not valid: {error}"),
        ),
    };
    write_line(reader.get_mut(), &reply)
}

/// Returns true if the process behind `stream` runs `program`. Any doubt counts as no.
fn runs_program(stream: &Stream, program: &Path) -> bool {
    let caller = || -> io::Result<PathBuf> {
        let pid = stream.peer_creds()?.pid();
        let pid = pid.ok_or_else(|| io::Error::other("the client has no process ID"))?;
        std::fs::canonicalize(process::program_of(pid)?)
    };
    match (caller(), std::fs::canonicalize(program)) {
        (Ok(caller), Ok(program)) => caller == program,
        _ => false,
    }
}

/// Writes `value` as one line of JSON.
fn write_line<T: Serialize>(stream: &mut Stream, value: &T) -> io::Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()
}

/// Sends `request` to the scheduler of `home`. Returns `None` if none is running.
///
/// # Errors
///
/// Returns an error if the conversation breaks off.
pub fn call(home: &Home, request: &Request) -> io::Result<Option<Reply>> {
    let absent = |error: &io::Error| {
        matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
        )
    };
    let stream = match pipe_name(home).and_then(Stream::connect) {
        Ok(stream) => stream,
        Err(error) if absent(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut reader = BufReader::new(stream);
    write_line(reader.get_mut(), request)?;
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        let text = "the scheduler ended before it answered";
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, text));
    }
    Ok(Some(serde_json::from_str(&line)?))
}
