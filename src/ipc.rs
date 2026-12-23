//! The conversation between clients and the scheduler.
//!
//! A client connects to a named pipe, sends one request as a line of JSON and gets one line back.

use crate::config::Home;
use crate::files;
use crate::model::Attempt;
use crate::report::RunView;
use interprocess::local_socket::{GenericNamespaced, ListenerOptions, Name, Stream, prelude::*};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

/// The largest request, which leaves plenty of room for handoffs.
const MAX_REQUEST_BYTES: u64 = 4 * 1024 * 1024;

/// What a client can ask for.
///
/// There is deliberately no request that approves a run. A controller could send it too.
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
    },
    /// Use a halted or paused provider again.
    ResumeProvider {
        /// The provider.
        provider: String,
    },
    /// Finish the current attempts and end the scheduler.
    Drain,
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

/// Returns the pipe name of `home`. Different home folders never share a pipe.
fn pipe_name(home: &Home) -> io::Result<Name<'static>> {
    let path = std::fs::canonicalize(home.path())?;
    let digest = files::hex(&Sha256::digest(path.to_string_lossy().to_lowercase()));
    format!("ettin-{}", &digest[..16]).to_ns_name::<GenericNamespaced>()
}

/// Starts to accept clients in the background and returns the requests they send.
///
/// # Errors
///
/// Returns an error if the pipe can't be created.
pub fn listen(home: &Home) -> io::Result<Receiver<Call>> {
    let listener = ListenerOptions::new()
        .name(pipe_name(home)?)
        .create_sync()?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for connection in listener.incoming() {
            match connection {
                Ok(stream) => {
                    // A client that never sends anything only blocks its own thread.
                    let sender = sender.clone();
                    thread::spawn(move || {
                        if let Err(error) = serve(stream, &sender) {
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
fn serve(stream: Stream, calls: &Sender<Call>) -> io::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .by_ref()
        .take(MAX_REQUEST_BYTES)
        .read_line(&mut line)?;
    let reply = match serde_json::from_str(&line) {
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
    reader.read_line(&mut line)?;
    Ok(Some(serde_json::from_str(&line)?))
}
