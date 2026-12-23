//! What differs between providers: the command line and the meaning of the output.

use crate::config::AdapterKind;
use crate::host::Exit;
use crate::model::{Ending, WorkerResult};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// What the output of a session says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// How it ended.
    pub ending: Ending,
    /// Set if the provider charged beyond the subscription, with the reset time if it gave one.
    pub overage: Option<Option<Timestamp>>,
}

/// Translates between the scheduler and one kind of agent.
pub trait Adapter {
    /// Returns the arguments that start a fresh session, which reads its prompt from standard input.
    fn arguments(&self) -> Vec<String>;

    /// Returns true if this line of the output says that work is charged beyond the subscription.
    fn is_paid_overage(&self, line: &str) -> bool;

    /// Returns what a finished session did, given its output, its error output and its exit.
    fn read_session(&self, stream: &str, stderr: &str, exit: &Exit) -> Session;
}

/// Returns the adapter of the given kind.
pub fn adapter(kind: AdapterKind) -> &'static dyn Adapter {
    match kind {
        AdapterKind::Fake => &Fake,
    }
}

/// One line in the output of the simulated agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "type")]
pub enum FakeEvent {
    /// The usage limit was reached.
    Limit {
        /// When it resets.
        resets_at: Option<Timestamp>,
    },
    /// Work is charged beyond the subscription.
    Overage {
        /// When the subscription covers work again.
        resets_at: Option<Timestamp>,
    },
    /// The sign-in was rejected.
    SignedOut,
    /// The service had a temporary problem.
    Unavailable,
    /// The final result.
    Result {
        /// The result.
        result: Box<WorkerResult>,
    },
}

/// The adapter of the simulated agent.
struct Fake;

impl Adapter for Fake {
    fn arguments(&self) -> Vec<String> {
        Vec::new()
    }

    fn is_paid_overage(&self, line: &str) -> bool {
        matches!(serde_json::from_str(line), Ok(FakeEvent::Overage { .. }))
    }

    fn read_session(&self, stream: &str, stderr: &str, exit: &Exit) -> Session {
        let detail = match exit {
            Exit::NotStarted(detail) => {
                return Session {
                    ending: Ending::NeverStarted {
                        detail: detail.clone(),
                    },
                    overage: None,
                };
            }
            Exit::Code(code) => {
                let code = code.map_or("unknown".to_owned(), |code| code.to_string());
                format!(
                    "The session ended without a result, exit code {code}. {}",
                    stderr.trim()
                )
            }
        };
        let mut session = Session {
            ending: Ending::Crash { detail },
            overage: None,
        };
        for event in stream
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
        {
            match event {
                FakeEvent::Limit { resets_at } => session.ending = Ending::Quota { resets_at },
                FakeEvent::Overage { resets_at } => session.overage = Some(resets_at),
                FakeEvent::SignedOut => {
                    session.ending = Ending::SignedOut {
                        detail: "the token was revoked".to_owned(),
                    };
                }
                FakeEvent::Unavailable => {
                    session.ending = Ending::Transient {
                        detail: "The service is overloaded.".to_owned(),
                    };
                }
                // A result only counts if the process also ended well.
                FakeEvent::Result { result } if *exit == Exit::Code(Some(0)) => {
                    session.ending = Ending::Report(result);
                }
                FakeEvent::Result { .. } => {}
            }
        }
        session
    }
}
