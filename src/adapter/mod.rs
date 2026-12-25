//! What differs between providers: the command line and the meaning of the output.

mod claude;
mod codex;
mod fake;

pub use fake::FakeEvent;

use crate::config::{AdapterKind, Provider};
use crate::host::Exit;
use crate::model::{Access, Ending, TaskSpec};
use crate::process;
use jiff::Timestamp;
use serde_json::Value;
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

/// The JSON schema of [`crate::model::WorkerResult`] for a task without criteria.
const SCHEMA: &str = include_str!("../result-schema.json");

/// How long an agent may wait for one check. The time limit of the attempt ends it earlier.
const CHECK_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);

/// How long an agent program may take to answer a question about its account.
const TALK_TIMEOUT: Duration = Duration::from_secs(60);

/// What an adapter needs to know to start a session.
pub struct Job<'a> {
    /// The folder of the attempt. The agent must not write there.
    pub folder: &'a Path,
    /// The folder the agent starts in.
    pub directory: &'a Path,
    /// The approved task.
    pub spec: &'a TaskSpec,
    /// The settings of the provider.
    pub provider: &'a Provider,
    /// The ettin program, which also contains the tool server.
    pub ettin: &'a Path,
}

impl Job<'_> {
    /// Returns the workspaces with the `wanted` access, except the one that the agent starts in.
    fn other_folders(&self, wanted: impl Fn(Access) -> bool) -> Vec<String> {
        let workspaces = self.spec.workspaces.iter();
        workspaces
            .filter(|workspace| wanted(workspace.access) && workspace.path != self.directory)
            .map(|workspace| workspace.path.display().to_string())
            .collect()
    }
}

/// What the output of a session says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// How it ended.
    pub ending: Ending,
    /// Set if the provider charged beyond the subscription, with the reset time if it gave one.
    pub overage: Option<Option<Timestamp>>,
}

/// A model that a person can choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    /// The name in handoffs.
    pub name: String,
    /// The reasoning efforts that it knows, from low to high.
    pub efforts: Vec<String>,
}

impl Model {
    /// Returns the model called `name` with its `efforts`.
    fn new(name: &str, efforts: &[&str]) -> Self {
        Self {
            name: name.to_owned(),
            efforts: efforts.iter().map(|&effort| effort.to_owned()).collect(),
        }
    }
}

/// Something that an agent said or did during a session, for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// It wrote this text, which is Markdown.
    Said(String),
    /// It used a tool.
    Did {
        /// What it did, such as `Read`.
        action: String,
        /// With what, such as a file or a command.
        target: String,
    },
    /// This came back.
    Got {
        /// The text.
        text: String,
        /// Whether the tool failed.
        failed: bool,
    },
}

impl Step {
    /// Returns the use of a tool.
    fn did(action: &str, target: impl Into<String>) -> Self {
        Self::Did {
            action: action.to_owned(),
            target: target.into(),
        }
    }
}

/// Translates between the scheduler and one kind of agent.
pub trait Adapter {
    /// Returns the arguments that start a fresh session, which reads its prompt from standard input.
    fn arguments(&self, job: &Job<'_>) -> Vec<String>;

    /// Asks `program` whether a session can start without extra cost, without using a model.
    ///
    /// # Errors
    ///
    /// Returns how the attempt ends if it can't.
    fn preflight(&self, program: &Path) -> Result<(), Ending>;

    /// Returns true if this line of the output says that work is charged beyond the subscription.
    fn is_paid_overage(&self, line: &str) -> bool;

    /// Returns what a finished session did, given its output, its error output and its exit.
    fn read_session(&self, stream: &str, stderr: &str, exit: &Exit) -> Session;

    /// Returns the models that a person can choose, without using any of them. It may take a moment,
    /// and is empty if `program` doesn't tell.
    fn models(&self, program: &Path) -> Vec<Model>;

    /// Returns what this line of the output says for people. Most lines say nothing.
    fn read_steps(&self, line: &str) -> Vec<Step>;
}

/// Returns the JSON schema that the result of `spec` has to follow.
///
/// It only allows the criteria of the task, so an agent can't report under a name of its own.
///
/// # Panics
///
/// Panics if the built-in schema is not valid JSON.
pub fn schema(spec: &TaskSpec) -> Value {
    let mut schema: Value = serde_json::from_str(SCHEMA).expect("the built-in schema is valid");
    // An empty list of choices is not a valid schema.
    if !spec.criteria.is_empty() {
        let id = &mut schema["properties"]["acceptance"]["items"]["properties"]["id"];
        id["enum"] = Value::from(spec.criteria.clone());
    }
    schema
}

/// Returns the last two parts of `path`, which are enough to recognize a file.
fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path.split(['/', '\\']).collect();
    parts[parts.len().saturating_sub(2)..].join("/")
}

/// Returns the adapter of the given kind.
pub fn adapter(kind: AdapterKind) -> &'static dyn Adapter {
    match kind {
        AdapterKind::Claude => &claude::Claude,
        AdapterKind::Codex => &codex::Codex,
        AdapterKind::Fake => &fake::Fake,
    }
}

/// Returns the program of an agent if it is installed in a usual place.
pub fn find_program(kind: AdapterKind) -> Option<PathBuf> {
    let (own, name) = match kind {
        AdapterKind::Claude => (claude::usual_program(), "claude.exe"),
        AdapterKind::Codex => (codex::usual_program(), "codex.exe"),
        AdapterKind::Fake => return None,
    };
    let folders = std::env::var_os("PATH").unwrap_or_default();
    let others = std::env::split_paths(&folders).map(|folder| folder.join(name));
    own.into_iter()
        .chain(others)
        .find(|program| program.is_file())
}

/// Returns a command for an agent program that only knows the account the person signed in with.
///
/// Variables of a surrounding session or with API keys could change who pays.
pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(process::CREATE_NO_WINDOW);
    for (name, _) in std::env::vars_os() {
        if is_foreign(&name.to_string_lossy()) {
            command.env_remove(name);
        }
    }
    command
}

/// Returns true for environment variables that could point an agent to another account or session.
fn is_foreign(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let prefixes = [
        "ANTHROPIC_",
        "CLAUDECODE",
        "CLAUDE_CODE_",
        "OPENAI_",
        "CODEX_",
    ];
    name != "CODEX_HOME" && prefixes.iter().any(|prefix| name.starts_with(prefix))
}

/// Starts `program`, sends `input` and returns its lines up to the one that is `last`, or all.
///
/// # Errors
///
/// Returns how the attempt ends if the program can't be started or doesn't finish in time.
fn talk(
    program: &Path,
    arguments: &[&str],
    input: &str,
    mut last: impl FnMut(&str) -> bool,
) -> Result<Vec<String>, Ending> {
    let failed = |error: io::Error| Ending::NeverStarted {
        detail: format!("{}: {error}.", program.display()),
    };
    let mut child = command(program)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    // The input stays open until the end, because servers stop when it closes.
    let mut stdin = child.stdin.take().expect("the input is piped");
    let stdout = child.stdout.take().expect("the output is piped");
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    // A program that ends without reading is judged by what it said.
    let _ = stdin.write_all(input.as_bytes());
    let started = Instant::now();
    let mut lines = Vec::new();
    let result = loop {
        match receiver.recv_timeout(TALK_TIMEOUT.saturating_sub(started.elapsed())) {
            Ok(line) => {
                let done = last(&line);
                lines.push(line);
                if done {
                    break Ok(lines);
                }
            }
            Err(RecvTimeoutError::Disconnected) => break Ok(lines),
            Err(RecvTimeoutError::Timeout) => {
                break Err(Ending::Transient {
                    detail: "The agent program did not tell its account in time.".to_owned(),
                });
            }
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    result
}

/// Returns the ending of a session that never got to the point of having output, if it is one.
fn early_end(exit: &Exit) -> Option<Ending> {
    match exit {
        Exit::Code(_) => None,
        Exit::NotStarted(detail) => Some(Ending::NeverStarted {
            detail: detail.clone(),
        }),
        Exit::Refused(ending) => Some(ending.clone()),
        Exit::Stalled { seconds } => Some(Ending::Crash {
            detail: format!(
                "The session was ended after {} minutes without output or work.",
                seconds / 60
            ),
        }),
    }
}

/// Returns the report in `value`, or a crash if it doesn't follow the schema.
fn parse_result(value: &Value) -> Ending {
    match serde_json::from_value(value.clone()) {
        Ok(result) => Ending::Report(result),
        Err(error) => Ending::Crash {
            detail: format!("The session ended without a valid result: {error}."),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        Acceptance, CheckCommand, ClaimedStatus, FailureKind, Finding, Machine, Severity,
        WorkerResult, Workspace,
    };

    /// Returns a result that uses every field.
    pub(super) fn result() -> WorkerResult {
        WorkerResult {
            status: ClaimedStatus::Done,
            failure: FailureKind::None,
            summary: "Fine.".to_owned(),
            acceptance: vec![Acceptance {
                id: "works".to_owned(),
                met: true,
                evidence: "It ran.".to_owned(),
            }],
            findings: vec![Finding {
                severity: Severity::Minor,
                kind: FailureKind::Technical,
                description: "A typo.".to_owned(),
            }],
            decisions_needed: vec!["Which one?".to_owned()],
            carry_forward: vec!["A fact.".to_owned()],
        }
    }

    /// Calls `use_job` with a task that has these folders, and a check if asked for.
    pub(super) fn job<R>(
        write: &[&str],
        read: &[&str],
        check: bool,
        use_job: impl FnOnce(&Job<'_>) -> R,
    ) -> R {
        let workspace = |path: &&str, access| Workspace {
            name: (*path).to_owned(),
            path: path.into(),
            access,
            ignore: Vec::new(),
        };
        let writable = write.iter().map(|path| workspace(path, Access::Write));
        let readable = read.iter().map(|path| workspace(path, Access::Read));
        let command = CheckCommand {
            program: "cmd.exe".into(),
            args: Vec::new(),
            workspace: "code".to_owned(),
        };
        let spec = TaskSpec {
            id: "a".to_owned(),
            provider: "agent".to_owned(),
            brief: String::new(),
            depends_on: Vec::new(),
            workspaces: writable.chain(readable).collect(),
            machine: Machine::Light,
            criteria: Vec::new(),
            checks: check
                .then(|| ("build".to_owned(), command))
                .into_iter()
                .collect(),
            reviews: None,
            wanted: Default::default(),
        };
        let provider = Provider {
            adapter: AdapterKind::Fake,
            program: None,
            model: None,
            effort: None,
        };
        use_job(&Job {
            folder: Path::new("C:\\Home\\a"),
            directory: &spec.workspaces[0].path,
            spec: &spec,
            provider: &provider,
            ettin: Path::new("C:\\ettin\\ettin.exe"),
        })
    }

    /// Checks that the schema names exactly the fields that the result has.
    #[test]
    fn schema_matches_the_result() {
        /// Compares an object with its schema, and the same for everything inside.
        fn compare(schema: &Value, value: &Value) {
            if let Some(items) = value.as_array() {
                items
                    .iter()
                    .for_each(|item| compare(&schema["items"], item));
            }
            let Some(fields) = value.as_object() else {
                return;
            };
            let known = schema["properties"].as_object().unwrap();
            assert!(fields.keys().eq(known.keys()), "{fields:?}");
            // Codex insists that every property is required.
            let required = schema["required"].as_array().unwrap();
            assert!(required.len() == known.len() && schema["additionalProperties"] == false);
            fields
                .iter()
                .for_each(|(name, value)| compare(&known[name], value));
        }
        let schema = serde_json::from_str(SCHEMA).unwrap();
        compare(&schema, &serde_json::to_value(result()).unwrap());
    }

    /// Checks that a result can only name the criteria of its task.
    #[test]
    fn schema_lists_the_criteria() {
        let mut spec = job(&["C:\\Code"], &[], false, |job| job.spec.clone());
        let id = |spec: &TaskSpec| {
            schema(spec)["properties"]["acceptance"]["items"]["properties"]["id"].clone()
        };
        assert_eq!(id(&spec), serde_json::json!({ "type": "string" }));
        spec.criteria = vec!["builds".to_owned(), "reads-well".to_owned()];
        let expected = serde_json::json!({ "type": "string", "enum": ["builds", "reads-well"] });
        assert_eq!(id(&spec), expected);
    }

    /// Checks that a result with an extra name for the task is as good as one without.
    #[test]
    fn extra_task_name_is_ignored() {
        let mut value = serde_json::to_value(result()).unwrap();
        value["task"] = Value::from("another name");
        assert_eq!(parse_result(&value), Ending::Report(Box::new(result())));
    }

    /// Checks that no variable can move a session to another account.
    #[test]
    fn foreign_variables_are_removed() {
        for name in [
            "ANTHROPIC_API_KEY",
            "CLAUDECODE",
            "Codex_Api_Key",
            "OPENAI_BASE_URL",
        ] {
            assert!(is_foreign(name), "{name}");
        }
        for name in ["CODEX_HOME", "CLAUDE_CONFIG_DIR", "PATH"] {
            assert!(!is_foreign(name), "{name}");
        }
    }
}
