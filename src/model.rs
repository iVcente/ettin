//! The durable state of the scheduler.
//!
//! These types are plain data. The rules that change them live in [`crate::engine`].

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

/// Whether a task may change a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Access {
    /// The task only reads. Several readers can share a workspace.
    Read,
    /// The task may edit. It needs the workspace for itself.
    Write,
}

/// How much of the machine a task needs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Machine {
    /// Ordinary work that can overlap with anything except [`Machine::Quiet`].
    #[default]
    Light,
    /// Builds, editor runs and renders. Only one heavy task runs at a time.
    Heavy,
    /// Benchmarks. Nothing else may run at the same time.
    Quiet,
}

/// A workspace that an approved task may use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    /// The name the project gives it.
    pub name: String,
    /// The absolute folder, resolved when the handoff was submitted.
    pub path: PathBuf,
    /// What the task may do there.
    pub access: Access,
    /// Names of generated folders that don't count as changes.
    pub ignore: Vec<String>,
}

/// A command the project trusts to produce evidence, such as a build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckCommand {
    /// The program to run.
    pub program: PathBuf,
    /// The arguments, passed without a shell.
    pub args: Vec<String>,
    /// The name of the workspace the command runs in.
    pub workspace: String,
}

/// The approved description of a task. Only a person can change it after submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSpec {
    /// The ID, unique within its run.
    pub id: String,
    /// The provider that runs it. The scheduler never picks another one.
    pub provider: String,
    /// The instructions for the agent.
    pub brief: String,
    /// Tasks of the same run that have to be done first.
    pub depends_on: Vec<String>,
    /// The folders it may use.
    pub workspaces: Vec<Workspace>,
    /// How much of the machine it needs.
    pub machine: Machine,
    /// Criteria the agent has to report as met, each with evidence.
    pub criteria: Vec<String>,
    /// Checks that must have passed on the final files, by name.
    pub checks: BTreeMap<String, CheckCommand>,
    /// What the handoff says about the model. It wins over every other choice.
    #[serde(default, skip_serializing_if = "ModelChoice::is_empty")]
    pub wanted: ModelChoice,
}

/// The model of an agent and how hard it thinks. The agent program decides what is missing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelChoice {
    /// The model.
    pub model: Option<String>,
    /// The reasoning effort.
    pub effort: Option<String>,
}

impl ModelChoice {
    /// Returns true if everything is left to the agent program.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Returns this choice with the gaps filled from `other`.
    pub fn or(&self, other: &Self) -> Self {
        Self {
            model: self.model.clone().or_else(|| other.model.clone()),
            effort: self.effort.clone().or_else(|| other.effort.clone()),
        }
    }

    /// Returns what is wrong with the names, or `None`. They become arguments of the agent program.
    pub fn problem(&self) -> Option<String> {
        let allowed = |c: char| c.is_ascii_alphanumeric() || "-_.:/[]".contains(c);
        let bad = |name: &&String| {
            !name.starts_with(|c: char| c.is_ascii_alphanumeric()) || !name.chars().all(allowed)
        };
        let name = self.model.iter().chain(&self.effort).find(bad)?;
        Some(format!("'{name}' is not a valid model or effort"))
    }
}

impl fmt::Display for ModelChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.model.as_deref().unwrap_or("its own default model"))?;
        match &self.effort {
            Some(effort) => write!(f, ", {effort} effort"),
            None => Ok(()),
        }
    }
}

/// Where a task stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskStatus {
    /// It can start once nothing holds it back.
    Pending,
    /// An attempt is reserved or running.
    Active,
    /// It finished and its evidence was accepted.
    Done,
    /// It ended without meeting its goal.
    Partial,
    /// It needs a person.
    Blocked,
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Done => "done",
            Self::Partial => "partial",
            Self::Blocked => "blocked",
        })
    }
}

/// A task with its progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// What was approved.
    pub spec: TaskSpec,
    /// The model of every attempt. It is fixed by the first approval.
    #[serde(default)]
    pub choice: ModelChoice,
    /// Where it stands.
    pub status: TaskStatus,
    /// The number of attempts created so far.
    pub attempts: u32,
    /// Automatic repairs used.
    pub repairs: u32,
    /// Retries requested by a client.
    pub retries: u32,
    /// Temporary service errors seen in a row.
    pub transient_failures: u32,
    /// Attempts in a row that ended before the agent started.
    pub launch_failures: u32,
    /// The earliest time of the next attempt, when it has to wait.
    pub not_before: Option<Timestamp>,
    /// What the next attempt should know about the previous one.
    pub resume_note: Option<String>,
    /// What a person decided after the brief was written. Every later attempt gets it.
    #[serde(default)]
    pub directions: Vec<String>,
    /// One sentence about the latest change, for people.
    pub outcome: String,
}

/// Whether the scheduler may start work of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunControl {
    /// New attempts may start.
    Active,
    /// Current attempts finish, but no new one starts. Its row goes on without it.
    Paused,
    /// Like `Paused`, but what is behind it in its row waits too.
    Barrier,
    /// Current attempts are ended and nothing starts again. This is final.
    Cancelled,
}

/// One submitted handoff with a snapshot of its plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    /// The ID chosen by the controller.
    pub id: String,
    /// The project it belongs to.
    pub project: String,
    /// A short description for people.
    pub title: String,
    /// The digest of the resolved plan. Approval applies to exactly this plan.
    pub digest: String,
    /// Who submitted it, as stated by the client.
    pub submitted_by: String,
    /// When it was submitted.
    pub submitted_at: Timestamp,
    /// When it was approved. Nothing starts before that.
    pub approved_at: Option<Timestamp>,
    /// Whether the settings of the project approved it instead of a person.
    #[serde(default)]
    pub automatic: bool,
    /// The runs that have to succeed first.
    #[serde(default)]
    pub after: Vec<String>,
    /// The time before which nothing starts.
    #[serde(default)]
    pub start_at: Option<Timestamp>,
    /// Whether it runs next to other runs, even with the same provider or in the same folder.
    #[serde(default)]
    pub parallel: bool,
    /// The row on the timeline that a person gave it. Runs of one agent in the same row take turns.
    #[serde(default)]
    pub row: Option<u32>,
    /// The run that it stands below on the timeline. It doesn't start before that one does.
    #[serde(default)]
    pub beside: Option<String>,
    /// Its place in the queue, if a person moved it. Otherwise the approval decides.
    #[serde(default)]
    pub queued_at: Option<Timestamp>,
    /// When the time window opened, which is the start of the first attempt or a later approval.
    #[serde(default)]
    pub window_from: Option<Timestamp>,
    /// The workspaces whose state is saved right before the first attempt.
    #[serde(default)]
    pub snapshot: BTreeMap<String, PathBuf>,
    /// How many hours after the first start new attempts may still start.
    pub window_hours: Option<u32>,
    /// Whether new attempts may start.
    pub control: RunControl,
    /// The tasks in submission order, which is also their priority.
    pub tasks: Vec<Task>,
}

impl Run {
    /// Returns the task called `id`.
    pub fn task(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|task| task.spec.id == id)
    }

    /// Returns the task called `id` for editing.
    pub fn task_mut(&mut self, id: &str) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|task| task.spec.id == id)
    }

    /// Returns what the queue is sorted by.
    pub fn place(&self) -> (Option<Timestamp>, Timestamp, &str) {
        let since = self.queued_at.or(self.approved_at);
        (since, self.submitted_at, &self.id)
    }

    /// Returns the row that it shares with others, or `None` if it has one of its own.
    pub fn shared_row(&self) -> Option<u32> {
        self.row.or((!self.parallel).then_some(0))
    }

    /// Returns the provider of its first task that isn't done, or of the last one.
    pub fn provider(&self) -> Option<&str> {
        let mut tasks = self.tasks.iter();
        let open = tasks.find(|task| task.status != TaskStatus::Done);
        let task = open.or(self.tasks.last());
        task.map(|task| task.spec.provider.as_str())
    }

    /// Returns true if a person put it on hold.
    pub fn is_held(&self) -> bool {
        matches!(self.control, RunControl::Paused | RunControl::Barrier)
    }

    /// Returns true if nothing of it will ever start again.
    pub fn is_over(&self) -> bool {
        self.control == RunControl::Cancelled || self.is_done()
    }

    /// Returns true once any work was started.
    pub fn has_started(&self) -> bool {
        self.tasks.iter().any(|task| task.attempts > 0)
    }

    /// Returns true if every task is done, so runs that build on this one can start.
    pub fn is_done(&self) -> bool {
        self.tasks
            .iter()
            .all(|task| task.status == TaskStatus::Done)
    }

    /// Returns the time after which no attempt may start, if there is one yet.
    pub fn deadline(&self) -> Option<Timestamp> {
        let hours = self.window_hours?;
        // Runs that began under an older version only know when they were approved.
        let began = self.tasks.iter().any(|task| task.attempts > 0);
        let from = self.window_from.or(self.approved_at.filter(|_| began));
        Some(from? + jiff::SignedDuration::from_hours(i64::from(hours)))
    }
}

/// The identity of an operating system process.
///
/// Windows reuses process IDs, so the ID alone could point at a stranger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessIdentity {
    /// The process ID.
    pub pid: u32,
    /// The creation time in the system's own units.
    pub created: u64,
}

/// How far an attempt has come.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "phase")]
pub enum Phase {
    /// It was recorded, but no host process has claimed it yet.
    Reserved,
    /// A host process owns it.
    Running {
        /// The host process.
        host: ProcessIdentity,
        /// Set before the scheduler ends the worker, so the reason survives a crash.
        stop: Option<StopReason>,
    },
    /// It ended and was judged.
    Finished {
        /// When it ended.
        at: Timestamp,
        /// What the scheduler concluded.
        verdict: String,
        /// What the agent reported, if it got that far.
        result: Option<WorkerResult>,
        /// Reasons why the reported result was not accepted.
        gaps: Vec<String>,
    },
}

/// Why the scheduler ended a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StopReason {
    /// The provider started to charge beyond the subscription.
    PaidOverage,
    /// It ran longer than any task may.
    TimeLimit,
    /// Its run was cancelled.
    Cancelled,
    /// A person ended all agents together with ettin.
    Shutdown,
}

/// One try at a task, in one fresh agent process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    /// The run it belongs to.
    pub run: String,
    /// The task it belongs to.
    pub task: String,
    /// The number of the attempt, starting at one.
    pub number: u32,
    /// The provider that runs it.
    pub provider: String,
    /// The workspaces it holds until it finishes.
    pub workspaces: Vec<Workspace>,
    /// The share of the machine it holds until it finishes.
    pub machine: Machine,
    /// When it was reserved.
    pub reserved_at: Timestamp,
    /// How far it has come.
    pub phase: Phase,
}

impl Attempt {
    /// Returns the ID, made of the run, the task and the attempt number.
    pub fn id(&self) -> String {
        format!("{}/{}/{}", self.run, self.task, self.number)
    }

    /// Returns true if it was open at the same time as `other`.
    pub fn overlaps(&self, other: &Self) -> bool {
        let starts_before_end = |first: &Self, second: &Self| match second.phase {
            Phase::Finished { at, .. } => first.reserved_at < at,
            Phase::Reserved | Phase::Running { .. } => true,
        };
        starts_before_end(self, other) && starts_before_end(other, self)
    }

    /// Returns true until the attempt was judged. Its resources stay held that long.
    pub fn is_open(&self) -> bool {
        !matches!(self.phase, Phase::Finished { .. })
    }
}

/// What the scheduler knows about a provider.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderState {
    /// No attempt starts before this time.
    pub paused_until: Option<Timestamp>,
    /// Why a person has to look at the provider before it can be used again.
    pub halted: Option<String>,
    /// Usage limits hit since the last completed session.
    pub quota_strikes: u32,
}

/// What a person decided about a project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectState {
    /// Whether new runs start without a person who approves them.
    pub automatic: bool,
    /// Whether a person stopped it, so that nothing new of it starts.
    #[serde(default)]
    pub stopped: bool,
    /// The group that the window shows it in.
    #[serde(default)]
    pub group: Option<String>,
    /// Whether a person removed it, which happens once its agents have ended.
    #[serde(default)]
    pub leaving: bool,
}

/// Everything the scheduler has to remember.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The runs by ID.
    pub runs: BTreeMap<String, Run>,
    /// The attempts by ID.
    pub attempts: BTreeMap<String, Attempt>,
    /// The providers by name.
    pub providers: BTreeMap<String, ProviderState>,
    /// The projects by ID, as far as a person decided anything about them.
    pub projects: BTreeMap<String, ProjectState>,
    /// The program outside of ettin that keeps heavy work from starting, for people.
    ///
    /// It is only looked up while heavy work could start.
    pub outside_program: Option<String>,
}

impl State {
    /// Returns the attempts that still hold resources.
    pub fn open_attempts(&self) -> impl Iterator<Item = &Attempt> {
        self.attempts.values().filter(|attempt| attempt.is_open())
    }
}

/// How the agent describes the end of its own work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClaimedStatus {
    /// Everything was finished.
    Done,
    /// Some of it was finished.
    Partial,
    /// It could not continue.
    Blocked,
}

/// What kept an agent from finishing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailureKind {
    /// Nothing failed.
    #[default]
    None,
    /// Something that another attempt could fix.
    Technical,
    /// A permission was missing.
    Permission,
    /// A person has to decide something.
    Decision,
}

/// The agent's answer to one acceptance criterion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acceptance {
    /// The criterion.
    pub id: String,
    /// Whether it is met.
    pub met: bool,
    /// What shows that it is met.
    pub evidence: String,
}

/// How much a finding matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    /// It has to be fixed before anything builds on the work.
    Blocking,
    /// It should be fixed at some point.
    Minor,
}

/// A problem that an agent noticed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// How much it matters.
    pub severity: Severity,
    /// Whether another attempt could fix it or a person has to decide.
    pub kind: FailureKind,
    /// What is wrong and where.
    pub description: String,
}

/// The structured result every agent has to return.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerResult {
    /// How it describes the end of the work.
    pub status: ClaimedStatus,
    /// What kept it from finishing.
    #[serde(default)]
    pub failure: FailureKind,
    /// A short summary.
    pub summary: String,
    /// One entry per acceptance criterion.
    #[serde(default)]
    pub acceptance: Vec<Acceptance>,
    /// Problems it noticed. They stay visible even when the task is done.
    #[serde(default)]
    pub findings: Vec<Finding>,
    /// Questions for a person.
    #[serde(default)]
    pub decisions_needed: Vec<String>,
    /// Facts that later tasks need.
    #[serde(default)]
    pub carry_forward: Vec<String>,
}

/// How an agent session ended, in terms every provider shares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Ending {
    /// The session completed and returned a result.
    Report(Box<WorkerResult>),
    /// The usage limit was reached.
    Quota {
        /// When the provider says the limit resets.
        resets_at: Option<Timestamp>,
    },
    /// A person has to look at the provider before it can be used again.
    Halt {
        /// Why.
        reason: String,
    },
    /// The service had a temporary problem.
    Transient {
        /// What it said.
        detail: String,
    },
    /// The session ended without a usable result.
    Crash {
        /// What is known about it.
        detail: String,
    },
    /// The agent process was never started.
    NeverStarted {
        /// What is known about it.
        detail: String,
    },
    /// The scheduler ended it, because its run was cancelled.
    Cancelled,
    /// The scheduler ended it, because a person ended all agents. The work goes on later.
    Shutdown,
}
