//! The adapter of the simulated agent.

use super::{Adapter, Job, Model, Session, Step, early_end};
use crate::host::Exit;
use crate::model::{Ending, WorkerResult};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::path::Path;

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
    /// Something it said on the way.
    Message {
        /// The text.
        text: String,
    },
    /// The final result.
    Result {
        /// The result.
        result: Box<WorkerResult>,
    },
}

/// The adapter of the simulated agent.
pub(super) struct Fake;

impl Adapter for Fake {
    fn arguments(&self, _job: &Job<'_>) -> Vec<String> {
        Vec::new()
    }

    fn preflight(&self, _program: &Path) -> Result<(), Ending> {
        Ok(())
    }

    fn is_paid_overage(&self, line: &str) -> bool {
        matches!(serde_json::from_str(line), Ok(FakeEvent::Overage { .. }))
    }

    fn read_session(&self, stream: &str, stderr: &str, exit: &Exit) -> Session {
        if let Some(ending) = early_end(exit) {
            return Session {
                ending,
                overage: None,
            };
        }
        let detail = format!(
            "The session ended without a result, {exit:?}. {}",
            stderr.trim()
        );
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
                    session.ending = Ending::Halt {
                        reason: "sign-in failed, the token was revoked".to_owned(),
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
                FakeEvent::Result { .. } | FakeEvent::Message { .. } => {}
            }
        }
        session
    }

    fn models(&self, _program: &Path) -> Vec<Model> {
        vec![
            Model::new("large", &["low", "medium", "high"]),
            Model::new("small", &["low"]),
        ]
    }

    fn read_steps(&self, line: &str) -> Vec<Step> {
        match serde_json::from_str(line) {
            Ok(FakeEvent::Message { text }) => vec![Step::Said(text)],
            _ => Vec::new(),
        }
    }
}
