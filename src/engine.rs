//! The scheduling rules.
//!
//! Everything here is a function of the state and a time passed in. There is no input or output,
//! so a test can play a whole night in an instant and always get the same answer.

use crate::clock::{local, minutes};
use crate::config::Limits;
use crate::model::{
    Access, Attempt, ClaimedStatus, Ending, FailureKind, Machine, ModelChoice, Phase,
    ProcessIdentity, Run, RunControl, State, StopReason, Task, TaskSpec, TaskStatus, Workspace,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The repairs a task gets without anyone asking.
const AUTOMATIC_REPAIRS: u32 = 1;

/// The attempts in a row that may fail to start before a person has to look.
const LAUNCH_FAILURES: u32 = 3;

/// Why a request can't be carried out.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    /// There is no such run.
    #[error("there is no handoff '{0}'")]
    UnknownRun(String),
    /// There is no such task.
    #[error("handoff '{run}' has no task '{task}'")]
    UnknownTask {
        /// The run.
        run: String,
        /// The missing task.
        task: String,
    },
    /// There is nothing known about the provider.
    #[error("there is no provider '{0}' to resume")]
    UnknownProvider(String),
    /// A person chose a model that can't be one.
    #[error("{0}")]
    BadChoice(String),
    /// The ID belongs to a different plan.
    #[error(
        "handoff '{0}' already exists with a different plan, submit the new plan under a new ID"
    )]
    DifferentPlan(String),
    /// The approval was given for another plan.
    #[error("the approval doesn't match the stored plan of handoff '{0}'")]
    ApprovalMismatch(String),
    /// Only tasks that ended without success can be retried.
    #[error("task '{task}' is {status}, so there is nothing to try again")]
    NotRetryable {
        /// The task.
        task: String,
        /// Where it stands.
        status: TaskStatus,
    },
    /// The task was retried too often.
    #[error("task '{0}' has used all its retries")]
    RetriesUsed(String),
    /// Only a person can settle a task, and only one that ended without success.
    #[error("task '{task}' is {status}, only partial or blocked tasks can be accepted")]
    NotAcceptable {
        /// The task.
        task: String,
        /// Where it stands.
        status: TaskStatus,
    },
    /// Nothing can be done with a cancelled run.
    #[error("handoff '{0}' was cancelled, submit the work under a new ID")]
    Cancelled(String),
    /// What a run waits for only matters before it starts.
    #[error("handoff '{0}' has already started, so its place can't change")]
    Started(String),
    /// Instructions can only be changed for a run with one task.
    #[error("handoff '{0}' has several tasks, submit a new handoff instead")]
    SeveralTasks(String),
    /// Runs that wait for each other would never start.
    #[error("handoff '{0}' would wait for itself")]
    Circle(String),
}

/// How many runs that stand below each other are followed, which ends every circle.
const DEPTH: usize = 8;

/// What keeps a pending task from starting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wait {
    /// Nobody approved the run yet.
    Approval,
    /// The run is paused.
    Paused,
    /// The run was cancelled.
    Cancelled,
    /// A person stopped the project of the run.
    ProjectStopped(String),
    /// Another run has to succeed first.
    Run {
        /// That run.
        run: String,
        /// Where it stands, for people.
        stage: &'static str,
    },
    /// The run stands below another one on the timeline, which hasn't started.
    Beside(String),
    /// A run in front of it in its row lets nothing pass.
    Behind(String),
    /// The run starts later.
    Start(Timestamp),
    /// The time window of the run is over.
    WindowClosed,
    /// Another task has to be done first.
    Dependency {
        /// That task.
        task: String,
        /// Where it stands.
        status: TaskStatus,
    },
    /// The previous attempt asked for a break.
    Backoff(Timestamp),
    /// A person has to look at the provider.
    ProviderHalted {
        /// The provider.
        provider: String,
        /// What happened.
        reason: String,
    },
    /// The provider is at its usage limit.
    ProviderPaused {
        /// The provider.
        provider: String,
        /// When it can be tried again.
        until: Timestamp,
    },
    /// The provider is running something else.
    ProviderBusy {
        /// The provider.
        provider: String,
        /// The attempt it runs.
        holder: String,
    },
    /// Another attempt uses a workspace in a way that doesn't allow sharing.
    Workspace {
        /// The workspace.
        name: String,
        /// The attempt that holds it.
        holder: String,
    },
    /// Another attempt needs the machine.
    Machine {
        /// The attempt that holds it.
        holder: String,
    },
    /// Someone has a program open that needs the machine.
    OutsideProgram(String),
}

impl fmt::Display for Wait {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Approval => write!(f, "waiting for approval"),
            Self::Paused => write!(f, "the run is paused"),
            Self::Cancelled => write!(f, "the run was cancelled"),
            Self::ProjectStopped(project) => {
                write!(f, "the user stopped the project '{project}'")
            }
            Self::Run { run, stage } => write!(f, "waiting for handoff '{run}', which {stage}"),
            Self::Beside(run) => write!(f, "starts together with handoff '{run}'"),
            Self::Behind(run) => write!(f, "waiting behind handoff '{run}'"),
            Self::Start(at) => write!(f, "starts at {}", local(*at)),
            Self::WindowClosed => {
                write!(f, "the time window is over, a new approval opens it again")
            }
            Self::Dependency { task, status } => {
                write!(f, "waiting for '{task}', which is {status}")
            }
            Self::Backoff(until) => write!(f, "trying again at {}", local(*until)),
            Self::ProviderHalted { provider, reason } => {
                write!(f, "{provider} needs attention: {reason}")
            }
            Self::ProviderPaused { provider, until } => {
                write!(
                    f,
                    "{provider} is at its usage limit until {}",
                    local(*until)
                )
            }
            Self::ProviderBusy { provider, holder } => {
                write!(f, "{provider} is busy with {holder}")
            }
            Self::Workspace { name, holder } => write!(f, "workspace '{name}' is held by {holder}"),
            Self::Machine { holder } => write!(f, "the machine is held by {holder}"),
            Self::OutsideProgram(program) => write!(f, "waiting until {program} is closed"),
        }
    }
}

/// Adds a resolved `run` that waits for approval.
///
/// Returns false if the same plan was submitted before. The existing run is left as it is.
///
/// # Errors
///
/// Returns an error if the ID belongs to a different plan.
pub fn submit(state: &mut State, run: Run) -> Result<bool, EngineError> {
    // IDs become file names, and Windows ignores their case.
    let existing = state
        .runs
        .values()
        .find(|other| other.id.eq_ignore_ascii_case(&run.id));
    match existing {
        Some(other) if other.digest == run.digest => Ok(false),
        Some(other) => Err(EngineError::DifferentPlan(other.id.clone())),
        None => {
            state.runs.insert(run.id.clone(), run);
            Ok(true)
        }
    }
}

/// Adds `run` like [`submit`], and approves it if its project starts new runs by itself.
///
/// # Errors
///
/// Returns an error if the ID belongs to a different plan.
pub fn submit_and_start(state: &mut State, run: Run, now: Timestamp) -> Result<bool, EngineError> {
    let (id, digest) = (run.id.clone(), run.digest.clone());
    let project = state.projects.get(&run.project);
    let automatic = project.is_some_and(|project| project.automatic);
    let created = submit(state, run)?;
    if created && automatic {
        approve(state, &id, &digest, &BTreeMap::new(), now)?;
        run_mut(state, &id)?.automatic = true;
    }
    Ok(created)
}

/// Decides whether new runs of `project` start without a person who approves them.
pub fn set_automatic(state: &mut State, project: &str, automatic: bool) {
    let known = state.projects.entry(project.to_owned()).or_default();
    known.automatic = automatic;
}

/// Starts or stops `project`. Current attempts always finish.
pub fn set_stopped(state: &mut State, project: &str, stopped: bool) {
    let known = state.projects.entry(project.to_owned()).or_default();
    known.stopped = stopped;
}

/// Puts `project` into `group`, or into none.
pub fn set_group(state: &mut State, project: &str, group: Option<String>) {
    let known = state.projects.entry(project.to_owned()).or_default();
    known.group = group;
}

/// Returns true if an agent works on a run of `project`.
pub fn is_busy(state: &State, project: &str) -> bool {
    let mut open = state.open_attempts();
    open.any(|attempt| {
        let run = state.runs.get(&attempt.run);
        run.is_some_and(|run| run.project == project)
    })
}

/// Ends everything that is left to do in `project`, so that it can be removed.
pub fn close_project(state: &mut State, project: &str) {
    let known = state.projects.entry(project.to_owned()).or_default();
    known.stopped = true;
    known.leaving = true;
    let runs = state.runs.values_mut();
    for run in runs.filter(|run| run.project == project && !run.is_over()) {
        run.control = RunControl::Cancelled;
    }
}

/// Forgets `project` with all its runs and attempts, which must have ended.
pub fn remove_project(state: &mut State, project: &str) {
    let (gone, kept): (BTreeMap<_, _>, BTreeMap<_, _>) = std::mem::take(&mut state.runs)
        .into_iter()
        .partition(|(_, run)| run.project == project);
    state.runs = kept;
    for run in state.runs.values_mut() {
        // What was done already must not hold back other projects once nobody knows it any more.
        run.after
            .retain(|id| !gone.get(id).is_some_and(Run::is_done));
    }
    state
        .attempts
        .retain(|_, attempt| !gone.contains_key(&attempt.run));
    state.projects.remove(project);
}

/// Records that a person approved the plan with `digest`. Approving again opens a new time window.
///
/// The first approval also fixes the models. The `choices` replace the defaults of the tasks they
/// name, but never what the handoff says.
///
/// # Errors
///
/// Returns an error if the run doesn't exist or was cancelled, has a different plan or a choice can't
/// be used.
pub fn approve(
    state: &mut State,
    run: &str,
    digest: &str,
    choices: &BTreeMap<String, ModelChoice>,
    now: Timestamp,
) -> Result<(), EngineError> {
    let run = open_run_mut(state, run)?;
    if run.digest != digest {
        return Err(EngineError::ApprovalMismatch(run.id.clone()));
    }
    if let Some(problem) = choices.values().find_map(ModelChoice::problem) {
        return Err(EngineError::BadChoice(problem));
    }
    if run.approved_at.is_none() {
        for task in &mut run.tasks {
            if let Some(choice) = choices.get(&task.spec.id) {
                task.choice = task.spec.wanted.or(choice);
            }
        }
    } else if run.window_from.is_some() {
        run.window_from = Some(now);
    }
    run.approved_at = Some(now);
    Ok(())
}

/// Pauses or continues a run. Current attempts always finish.
///
/// # Errors
///
/// Returns an error if the run doesn't exist or was cancelled.
pub fn control(state: &mut State, run: &str, control: RunControl) -> Result<(), EngineError> {
    open_run_mut(state, run)?.control = control;
    Ok(())
}

/// Ends a run for good. The scheduler ends its current attempts, and nothing of it starts again.
///
/// # Errors
///
/// Returns an error if the run doesn't exist.
pub fn cancel(state: &mut State, run: &str) -> Result<(), EngineError> {
    keep_columns(state, run, |state| {
        run_mut(state, run)?.control = RunControl::Cancelled;
        Ok(())
    })
}

/// Records that a person takes the work of a task as it is, so that everything after it can go on.
///
/// # Errors
///
/// Returns an error if the task doesn't exist or isn't partial or blocked, or its run was cancelled.
pub fn accept(state: &mut State, run: &str, task: &str) -> Result<(), EngineError> {
    open_run_mut(state, run)?;
    let task = task_mut(state, run, task)?;
    if !matches!(task.status, TaskStatus::Partial | TaskStatus::Blocked) {
        return Err(EngineError::NotAcceptable {
            task: task.spec.id.clone(),
            status: task.status,
        });
    }
    task.status = TaskStatus::Done;
    task.resume_note = None;
    task.outcome = format!("Accepted by a person. Before that: {}", task.outcome);
    Ok(())
}

/// Lets a task that ended without success try again, up to the limit per task.
///
/// The `answer` is passed on to the agent, which may have stopped to ask for a decision.
///
/// # Errors
///
/// Returns an error if the task doesn't exist, isn't partial or blocked, or used all its retries, or
/// its run was cancelled.
pub fn retry(
    state: &mut State,
    run: &str,
    task: &str,
    answer: Option<&str>,
    limits: &Limits,
) -> Result<(), EngineError> {
    open_run_mut(state, run)?;
    let task = task_mut(state, run, task)?;
    if !matches!(task.status, TaskStatus::Partial | TaskStatus::Blocked) {
        return Err(EngineError::NotRetryable {
            task: task.spec.id.clone(),
            status: task.status,
        });
    }
    if task.retries >= limits.retries {
        return Err(EngineError::RetriesUsed(task.spec.id.clone()));
    }
    task.retries += 1;
    task.launch_failures = 0;
    task.status = TaskStatus::Pending;
    let answer = answer.map(str::trim).filter(|answer| !answer.is_empty());
    let answer = answer.map(|answer| format!("The owner decided: {answer}"));
    task.directions.extend(answer);
    task.resume_note = Some(format!(
        "A retry was requested. The previous attempt ended like this: {}",
        task.outcome
    ));
    task.outcome = "Retry requested.".to_owned();
    Ok(())
}

/// Decides whether `run` works next to others, even with the same provider or in the same folder.
///
/// # Errors
///
/// Returns an error if the run doesn't exist or was cancelled.
pub fn set_parallel(state: &mut State, run: &str, parallel: bool) -> Result<(), EngineError> {
    keep_columns(state, run, |state| {
        let run = open_run_mut(state, run)?;
        run.parallel = parallel;
        // In the row of another run it would still wait for that one.
        run.row = None;
        run.beside = None;
        Ok(())
    })
}

/// The place of a run among the others.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Arrangement {
    /// The runs that have to succeed first.
    pub after: Vec<String>,
    /// The time before which nothing starts.
    pub start_at: Option<Timestamp>,
    /// Runs that take each other's places in the queue, in their new order. Empty changes nothing.
    pub order: Vec<String>,
    /// The rows of all runs of its agent the way a person sees them. Empty changes nothing.
    ///
    /// A run that gets a row like this only waits for others in the same row.
    pub rows: BTreeMap<String, u32>,
    /// The run that it stands below. It starts together with that one, not before.
    pub beside: Option<String>,
}

impl Arrangement {
    /// Puts `id` in the place of the empty ID, which stands for a run that isn't there yet.
    pub fn name(&mut self, id: &str) {
        for own in self.order.iter_mut().filter(|own| own.is_empty()) {
            id.clone_into(own);
        }
        if let Some(row) = self.rows.remove("") {
            self.rows.insert(id.to_owned(), row);
        }
    }
}

/// Changes what `run` waits for and when its turn comes, as long as nothing of it was started.
///
/// # Errors
///
/// Returns an error if a run doesn't exist, if `run` was started or cancelled, or if it would wait
/// for itself in the end.
pub fn arrange(state: &mut State, run: &str, wanted: Arrangement) -> Result<(), EngineError> {
    let mut open: Vec<&String> = wanted.after.iter().collect();
    let mut seen = BTreeSet::new();
    while let Some(id) = open.pop() {
        if id == run {
            return Err(EngineError::Circle(run.to_owned()));
        }
        if seen.insert(id) {
            let other = state.runs.get(id);
            let other = other.ok_or_else(|| EngineError::UnknownRun(id.clone()))?;
            open.extend(&other.after);
        }
    }
    let beside = wanted.beside.as_ref();
    if let Some(other) = beside.filter(|other| !state.runs.contains_key(*other)) {
        return Err(EngineError::UnknownRun(other.clone()));
    }
    unstarted_run_mut(state, run)?;
    keep_columns(state, run, |state| {
        let own = run_mut(state, run)?;
        own.after = wanted.after;
        own.start_at = wanted.start_at;
        if wanted.beside.is_some() {
            // It runs next to that one, but still takes turns in its own row.
            own.row = own.shared_row();
        }
        own.parallel |= wanted.beside.is_some() || wanted.rows.contains_key(run);
        own.beside = wanted.beside;
        for (id, row) in &wanted.rows {
            if let Some(run) = state.runs.get_mut(id).filter(|run| !run.is_over()) {
                run.row = Some(*row);
            }
        }
        reorder(state, &wanted.order);
        Ok(())
    })?;
    if waits_for_itself(state, run) {
        return Err(EngineError::Circle(run.to_owned()));
    }
    Ok(())
}

/// Returns true if two runs take turns because of their row.
fn is_same_row(a: &Run, b: &Run) -> bool {
    let row = a.shared_row();
    row.is_some() && row == b.shared_row() && a.project == b.project && a.provider() == b.provider()
}

/// Returns the runs that wait in the row of `run`, in the order of the queue.
fn row_of(state: &State, run: &Run) -> Vec<String> {
    let waits = |other: &&Run| !other.is_over() && !other.has_started() && is_same_row(run, other);
    let mut row: Vec<&Run> = state.runs.values().filter(waits).collect();
    row.sort_by_key(|run| (run.place().0.is_none(), run.place()));
    row.into_iter().map(|run| run.id.clone()).collect()
}

/// Makes a `change` that can take `run` from its place. What stands below that place stays there, so it
/// stands below the run that comes to it.
fn keep_columns(
    state: &mut State,
    run: &str,
    change: impl FnOnce(&mut State) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    let old = run_mut(state, run)?.clone();
    let place = row_of(state, &old).iter().position(|id| id == run);
    change(state)?;
    let next = match place {
        // What was started or is alone in its row has nobody who could come to its place.
        None if old.has_started() => return Ok(()),
        None => None,
        Some(place) => row_of(state, &old).into_iter().nth(place),
    };
    if next.as_deref() == Some(run) {
        return Ok(());
    }
    let below = |other: &&Run| other.beside.as_deref() == Some(run) && !other.has_started();
    let below = state
        .runs
        .values()
        .filter(below)
        .map(|other| other.id.clone());
    for id in below.collect::<Vec<_>>() {
        run_mut(state, &id)?.beside = next.clone();
        if waits_for_itself(state, &id) {
            run_mut(state, &id)?.beside = None;
        }
    }
    Ok(())
}

/// Returns the runs that have to start or end before `run` because of its place.
fn earlier_places<'a>(state: &'a State, run: &'a Run) -> impl Iterator<Item = &'a str> {
    let row = state.runs.values().filter(|other| {
        // The others in front of it can be passed, for example while they are on hold.
        let blocks = other.beside.is_some() || other.control == RunControl::Barrier;
        blocks && is_ahead(other, run)
    });
    let named = run.after.iter().chain(&run.beside).map(String::as_str);
    named.chain(row.map(|other| other.id.as_str()))
}

/// Returns true if `other` is approved, not over and in front of `run` in the same row.
fn is_ahead(other: &Run, run: &Run) -> bool {
    other.id != run.id
        && other.approved_at.is_some()
        && !other.is_over()
        && is_same_row(other, run)
        && (run.approved_at.is_none() || other.place() < run.place())
}

/// Returns true if the place of the run called `id` makes it wait for itself in the end.
fn waits_for_itself(state: &State, id: &str) -> bool {
    let mut open = vec![id];
    let mut seen = BTreeSet::new();
    while let Some(run) = open.pop().and_then(|id| state.runs.get(id)) {
        // What was started waits for nobody.
        if run.has_started() || run.is_over() {
            continue;
        }
        for earlier in earlier_places(state, run) {
            if earlier == id {
                return true;
            }
            if seen.insert(earlier) {
                open.push(earlier);
            }
        }
    }
    false
}

/// Lets the runs in `order` take each other's places in the queue.
fn reorder(state: &mut State, order: &[String]) {
    let ids = order.iter().filter(|id| state.runs.contains_key(*id));
    let ids: Vec<&String> = ids.collect();
    // Without an approval a run is as far back as it would be if that came with it.
    let place = |id: &&String| {
        let run = &state.runs[*id];
        run.place().0.unwrap_or(run.submitted_at)
    };
    let mut places: Vec<Timestamp> = ids.iter().map(place).collect();
    places.sort();
    let mut last = Timestamp::MIN;
    for (id, place) in ids.into_iter().zip(places) {
        // Runs that were approved together share a time, which would leave their order open.
        let place = place.max(last + jiff::SignedDuration::from_nanos(1));
        last = place;
        if let Some(run) = state.runs.get_mut(id) {
            run.queued_at = Some(place);
        }
    }
}

/// Changes the title of `run` and the instructions of its only task, as long as it wasn't started.
///
/// A new `choice` of the model comes with what fills its gaps.
///
/// # Errors
///
/// Returns an error if the run doesn't exist, was started or cancelled, or has several tasks, or if
/// the choice can't be used.
pub fn revise(
    state: &mut State,
    run: &str,
    title: &str,
    brief: &str,
    choice: Option<(ModelChoice, ModelChoice)>,
) -> Result<(), EngineError> {
    if let Some(problem) = choice.as_ref().and_then(|(wanted, _)| wanted.problem()) {
        return Err(EngineError::BadChoice(problem));
    }
    let run = unstarted_run_mut(state, run)?;
    let [task] = run.tasks.as_mut_slice() else {
        return Err(EngineError::SeveralTasks(run.id.clone()));
    };
    task.spec.brief = brief.to_owned();
    if let Some((wanted, default)) = choice {
        task.choice = wanted.or(&default);
        task.spec.wanted = wanted;
    }
    run.title = title.to_owned();
    Ok(())
}

/// Returns the run called `id` for editing, unless it was cancelled or started.
fn unstarted_run_mut<'a>(state: &'a mut State, id: &str) -> Result<&'a mut Run, EngineError> {
    let run = open_run_mut(state, id)?;
    if run.has_started() {
        return Err(EngineError::Started(run.id.clone()));
    }
    Ok(run)
}

/// Gives a task that isn't done to another provider, which goes on with the files as they are.
///
/// A model belongs to one provider, so the task gets the `default` of the new one.
///
/// # Errors
///
/// Returns an error if the task doesn't exist, is active or done, or used all its retries, or its
/// run was cancelled.
pub fn hand_over(
    state: &mut State,
    run: &str,
    task: &str,
    provider: &str,
    default: ModelChoice,
    limits: &Limits,
) -> Result<(), EngineError> {
    open_run_mut(state, run)?;
    let status = task_mut(state, run, task)?.status;
    match status {
        TaskStatus::Partial | TaskStatus::Blocked => retry(state, run, task, None, limits)?,
        TaskStatus::Pending => {}
        TaskStatus::Active | TaskStatus::Done => {
            return Err(EngineError::NotRetryable {
                task: task.to_owned(),
                status,
            });
        }
    }
    keep_columns(state, run, |state| {
        let task = task_mut(state, run, task)?;
        task.spec.provider = provider.to_owned();
        task.spec.wanted = ModelChoice::default();
        task.choice = default;
        task.not_before = None;
        task.launch_failures = 0;
        task.transient_failures = 0;
        task.outcome = format!("Handed over to {provider}.");
        // The place at its old agent means nothing for the new one.
        let run = run_mut(state, run)?;
        run.row = None;
        run.beside = None;
        Ok(())
    })
}

/// Gives the first task of `run` that isn't done to `provider`, like hand_over(). Nothing changes if it
/// has that one already.
///
/// # Errors
///
/// Returns the errors of hand_over().
pub fn move_to(
    state: &mut State,
    run: &str,
    provider: &str,
    default: ModelChoice,
    limits: &Limits,
) -> Result<(), EngineError> {
    let mut tasks = run_mut(state, run)?.tasks.iter();
    let open = tasks.find(|task| task.status != TaskStatus::Done);
    match open.filter(|task| task.spec.provider != provider) {
        Some(task) => {
            let task = task.spec.id.clone();
            hand_over(state, run, &task, provider, default, limits)
        }
        None => Ok(()),
    }
}

/// Lets a halted or paused provider be used again.
///
/// # Errors
///
/// Returns an error if nothing is known about the provider.
pub fn resume_provider(state: &mut State, provider: &str) -> Result<(), EngineError> {
    match state.providers.get_mut(provider) {
        Some(known) => {
            *known = Default::default();
            Ok(())
        }
        None => Err(EngineError::UnknownProvider(provider.to_owned())),
    }
}

/// Returns what keeps `task` from starting at `now`, or `None` if it can start.
///
/// Only meaningful for pending tasks.
pub fn waiting_reason(state: &State, run: &Run, task: &Task, now: Timestamp) -> Option<Wait> {
    waiting_reason_within(state, run, task, now, DEPTH)
}

/// Returns true if what stands below `run` can start: it started, is over, or gets skipped now because
/// it is on hold.
fn has_come(state: &State, run: &Run, now: Timestamp, depth: usize) -> bool {
    if run.has_started() || run.is_over() {
        return true;
    }
    let Some(depth) = depth.checked_sub(1) else {
        return false;
    };
    if run.control != RunControl::Paused {
        return false;
    }
    let released = Run {
        control: RunControl::Active,
        ..run.clone()
    };
    let task = released.tasks.first();
    task.is_some_and(|task| waiting_reason_within(state, &released, task, now, depth).is_none())
}

/// Returns what the place of `run` on the timeline makes it wait for.
fn waiting_place(state: &State, run: &Run, now: Timestamp, depth: usize) -> Option<Wait> {
    if run.has_started() {
        return None;
    }
    let comes = |id: &String| {
        let other = state.runs.get(id);
        other.is_none_or(|other| has_come(state, other, now, depth))
    };
    if let Some(other) = run.beside.as_ref().filter(|other| !comes(other)) {
        return Some(Wait::Beside(other.clone()));
    }
    let blocks = |other: &&Run| {
        // Nothing may slip into the gap in front of a run that waits below another one.
        let gap = other.control == RunControl::Active
            && !other.has_started()
            && other.beside.as_ref().is_some_and(|other| !comes(other));
        is_ahead(other, run) && (other.control == RunControl::Barrier || gap)
    };
    let ahead = state.runs.values().filter(blocks);
    let last = ahead.max_by_key(|other| other.place());
    last.map(|other| Wait::Behind(other.id.clone()))
}

/// Does the work of waiting_reason() and follows places over at most `depth` runs on hold.
fn waiting_reason_within(
    state: &State,
    run: &Run,
    task: &Task,
    now: Timestamp,
    depth: usize,
) -> Option<Wait> {
    if run.control == RunControl::Cancelled {
        return Some(Wait::Cancelled);
    }
    if run.approved_at.is_none() {
        return Some(Wait::Approval);
    }
    if run.is_held() {
        return Some(Wait::Paused);
    }
    if is_stopped(state, &run.project) {
        return Some(Wait::ProjectStopped(run.project.clone()));
    }
    let earlier = run.after.iter().map(|id| (id, state.runs.get(id)));
    for (id, other) in earlier {
        if !other.is_some_and(Run::is_done) {
            return Some(Wait::Run {
                run: id.clone(),
                stage: other.map_or("is gone", unfinished_stage),
            });
        }
    }
    if let Some(at) = run.start_at
        && at > now
    {
        return Some(Wait::Start(at));
    }
    if let Some(wait) = waiting_place(state, run, now, depth) {
        return Some(wait);
    }
    if run.deadline().is_some_and(|deadline| now >= deadline) {
        return Some(Wait::WindowClosed);
    }
    for id in &task.spec.depends_on {
        let status = run
            .task(id)
            .map_or(TaskStatus::Blocked, |other| other.status);
        if status != TaskStatus::Done {
            return Some(Wait::Dependency {
                task: id.clone(),
                status,
            });
        }
    }
    if let Some(until) = task.not_before
        && until > now
    {
        return Some(Wait::Backoff(until));
    }
    let provider = task.spec.provider.clone();
    if let Some(known) = state.providers.get(&provider) {
        if let Some(reason) = known.halted.clone() {
            return Some(Wait::ProviderHalted { provider, reason });
        }
        if let Some(until) = known.paused_until
            && until > now
        {
            return Some(Wait::ProviderPaused { provider, until });
        }
    }
    let conflict = state
        .open_attempts()
        .find_map(|attempt| conflict(state, run, task, attempt));
    let outside = || {
        let program = state.outside_program.clone()?;
        (task.spec.machine != Machine::Light).then_some(Wait::OutsideProgram(program))
    };
    conflict.or_else(outside)
}

/// Returns true if a person stopped `project`.
pub fn is_stopped(state: &State, project: &str) -> bool {
    let known = state.projects.get(project);
    known.is_some_and(|project| project.stopped)
}

/// Returns where a `run` stands that isn't done yet, as the end of a sentence.
fn unfinished_stage(run: &Run) -> &'static str {
    let stuck = |task: &Task| matches!(task.status, TaskStatus::Partial | TaskStatus::Blocked);
    if run.control == RunControl::Cancelled {
        "was cancelled"
    } else if run.approved_at.is_none() {
        "waits for approval"
    } else if run.is_held() {
        "is paused"
    } else if run.tasks.iter().any(stuck) {
        "needs attention"
    } else {
        "isn't done yet"
    }
}

/// Returns true if something runs, or will go on by itself after a wait.
pub fn has_work(state: &State, now: Timestamp) -> bool {
    let goes_on = |run: &Run, task: &Task| {
        task.status == TaskStatus::Pending
            && matches!(
                waiting_reason(state, run, task, now),
                None | Some(Wait::Start(_) | Wait::Backoff(_) | Wait::ProviderPaused { .. })
            )
    };
    let mut runs = state.runs.values();
    state.open_attempts().next().is_some()
        || runs.any(|run| run.tasks.iter().any(|task| goes_on(run, task)))
}

/// Returns true if it matters now whether a heavy program runs outside of ettin.
///
/// While heavy work of ettin runs, such a program is most likely its own.
pub fn needs_free_machine(state: &State) -> bool {
    let wants = |run: &Run| {
        let mut tasks = run.tasks.iter();
        run.approved_at.is_some()
            && run.control != RunControl::Cancelled
            && !is_stopped(state, &run.project)
            && tasks.any(|task| {
                task.status == TaskStatus::Pending && task.spec.machine != Machine::Light
            })
    };
    let holds = |attempt: &Attempt| attempt.machine != Machine::Light;
    state.runs.values().any(wants) && !state.open_attempts().any(holds)
}

/// Returns why `task` of `run` can't run next to `attempt`, if it can't.
///
/// Runs in one row of an agent always take turns. Apart from that, a person who lets a run work in
/// parallel takes care of what it shares with others. Only work that needs the machine for itself still
/// gets it.
fn conflict(state: &State, run: &Run, task: &Task, attempt: &Attempt) -> Option<Wait> {
    let holder = attempt.id();
    let alone = |machine| machine == Machine::Quiet;
    if alone(task.spec.machine) || alone(attempt.machine) {
        return Some(Wait::Machine { holder });
    }
    let other = state.runs.get(&attempt.run);
    let takes_turns = other.is_some_and(|other| {
        let row = run.shared_row();
        attempt.provider == task.spec.provider
            && other.project == run.project
            && row.is_some()
            && row == other.shared_row()
    });
    let parallel = run.parallel || other.is_some_and(|other| other.parallel);
    if attempt.run != run.id && parallel && !takes_turns {
        return None;
    }
    if attempt.provider == task.spec.provider {
        return Some(Wait::ProviderBusy {
            provider: attempt.provider.clone(),
            holder,
        });
    }
    let holder_task = other.and_then(|run| run.task(&attempt.task));
    for wanted in &task.spec.workspaces {
        let clash = |held: &Workspace| {
            // The output of a check would look like a change to another reader.
            let checked = runs_check_in(&task.spec, wanted)
                || holder_task.is_some_and(|holder| runs_check_in(&holder.spec, held));
            workspaces_clash(wanted, held, checked)
        };
        if attempt.workspaces.iter().any(clash) {
            return Some(Wait::Workspace {
                name: wanted.name.clone(),
                holder,
            });
        }
    }
    let both_heavy = task.spec.machine == Machine::Heavy && attempt.machine == Machine::Heavy;
    both_heavy.then_some(Wait::Machine { holder })
}

/// Returns the runs that could change files under `attempt` while it was open, each with the names
/// that `attempt` has for these workspaces.
pub fn neighbors(state: &State, attempt: &Attempt) -> BTreeMap<String, BTreeSet<String>> {
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let others = state.attempts.values();
    for other in others.filter(|other| other.run != attempt.run && other.overlaps(attempt)) {
        let run = state.runs.get(&other.run);
        let task = run.and_then(|run| run.task(&other.task));
        let changes = |held: &&Workspace| {
            held.access == Access::Write || task.is_some_and(|task| runs_check_in(&task.spec, held))
        };
        for held in other.workspaces.iter().filter(changes) {
            let own = attempt.workspaces.iter();
            let names = own
                .filter(|own| is_same_place(own, held))
                .map(|own| own.name.clone());
            let names: Vec<String> = names.collect();
            if !names.is_empty() {
                found.entry(other.run.clone()).or_default().extend(names);
            }
        }
    }
    found
}

/// Returns true if `spec` has a check that runs in `workspace`.
fn runs_check_in(spec: &TaskSpec, workspace: &Workspace) -> bool {
    spec.checks
        .values()
        .any(|check| check.workspace == workspace.name)
}

/// Returns true if two tasks can't use these workspaces at the same time.
///
/// Readers share a folder, unless it is `checked`, which means that one of them runs commands there.
fn workspaces_clash(a: &Workspace, b: &Workspace, checked: bool) -> bool {
    let shared = !checked && a.access == Access::Read && b.access == Access::Read;
    !shared && is_same_place(a, b)
}

/// Returns true if one of the folders is the other one or inside of it.
fn is_same_place(a: &Workspace, b: &Workspace) -> bool {
    a.path.starts_with(&b.path) || b.path.starts_with(&a.path)
}

/// Reserves an attempt for every task that can start at `now` and returns their IDs.
///
/// Runs that were approved earlier go first, then those that were submitted earlier, unless a person
/// changed their places. Within a run, the order of the handoff decides.
pub fn reserve_ready(state: &mut State, now: Timestamp) -> Vec<String> {
    let mut order: Vec<&Run> = state.runs.values().collect();
    // What stands below another run comes after it, so that both can start at once.
    order.sort_by_cached_key(|run| {
        let mut above = vec![*run];
        while let Some(next) = above.last().and_then(|run| run.beside.as_ref())
            && let Some(next) = state.runs.get(next)
            && above.len() < DEPTH
        {
            above.push(next);
        }
        let last = above.iter().map(|run| run.place()).max();
        (last, above.len())
    });
    let order: Vec<String> = order.into_iter().map(|run| run.id.clone()).collect();
    let mut reserved = Vec::new();
    for run_id in order {
        for index in 0..state.runs[&run_id].tasks.len() {
            let run = &state.runs[&run_id];
            let task = &run.tasks[index];
            if task.status != TaskStatus::Pending || waiting_reason(state, run, task, now).is_some()
            {
                continue;
            }
            let attempt = Attempt {
                run: run_id.clone(),
                task: task.spec.id.clone(),
                number: task.attempts + 1,
                provider: task.spec.provider.clone(),
                workspaces: task.spec.workspaces.clone(),
                machine: task.spec.machine,
                reserved_at: now,
                phase: Phase::Reserved,
            };
            let id = attempt.id();
            if let Some(run) = state.runs.get_mut(&run_id) {
                run.window_from.get_or_insert(now);
            }
            if let Some(task) = state
                .runs
                .get_mut(&run_id)
                .and_then(|run| run.tasks.get_mut(index))
            {
                task.attempts += 1;
                task.status = TaskStatus::Active;
                task.outcome = format!("Attempt {} is active.", task.attempts);
            }
            state.attempts.insert(id.clone(), attempt);
            reserved.push(id);
        }
    }
    reserved
}

/// Records that `host` owns the attempt with `id`.
pub fn mark_running(state: &mut State, id: &str, host: ProcessIdentity) {
    if let Some(attempt) = state.attempts.get_mut(id) {
        attempt.phase = Phase::Running { host, stop: None };
    }
}

/// Records why the worker of the attempt with `id` is about to be ended.
pub fn mark_stopping(state: &mut State, id: &str, reason: StopReason) {
    if let Some(attempt) = state.attempts.get_mut(id)
        && let Phase::Running { stop, .. } = &mut attempt.phase
    {
        *stop = Some(reason);
    }
}

/// Returns the next time at which a waiting task could start on its own.
pub fn next_wake(state: &State, now: Timestamp) -> Option<Timestamp> {
    let tasks = state
        .runs
        .values()
        .flat_map(|run| run.tasks.iter().map(move |task| (run, task)));
    tasks
        .filter(|(_, task)| task.status == TaskStatus::Pending)
        .filter_map(|(run, task)| match waiting_reason(state, run, task, now)? {
            Wait::Start(until) | Wait::Backoff(until) | Wait::ProviderPaused { until, .. } => {
                Some(until)
            }
            _ => None,
        })
        .min()
}

/// Judges the attempt with `id`, frees its resources and decides what happens to its task.
///
/// `gaps` are the reasons why a reported result can't be believed. An attempt that was already
/// judged is left alone.
pub fn finish(
    state: &mut State,
    id: &str,
    ending: Ending,
    gaps: Vec<String>,
    limits: &Limits,
    now: Timestamp,
) {
    let Some(attempt) = state
        .attempts
        .get(id)
        .filter(|attempt| attempt.is_open())
        .cloned()
    else {
        return;
    };
    let result = match &ending {
        Ending::Report(result) => Some((**result).clone()),
        _ => None,
    };
    if result.is_some() {
        state
            .providers
            .entry(attempt.provider.clone())
            .or_default()
            .quota_strikes = 0;
    }
    let provider_note = apply_to_provider(state, &attempt.provider, &ending, limits, now);
    if let Some(task) = state
        .runs
        .get_mut(&attempt.run)
        .and_then(|run| run.task_mut(&attempt.task))
    {
        apply_to_task(task, ending, &gaps, provider_note, limits, now);
    }
    let verdict = state
        .runs
        .get(&attempt.run)
        .and_then(|run| run.task(&attempt.task))
        .map(|task| format!("{}: {}", task.status, task.outcome))
        .unwrap_or_default();
    if let Some(attempt) = state.attempts.get_mut(id) {
        attempt.phase = Phase::Finished {
            at: now,
            verdict,
            result,
            gaps,
        };
    }
}

/// Pauses or halts the provider when `ending` calls for it, and says what was done.
fn apply_to_provider(
    state: &mut State,
    name: &str,
    ending: &Ending,
    limits: &Limits,
    now: Timestamp,
) -> Option<String> {
    match ending {
        Ending::Quota { resets_at } => Some(pause_provider(state, name, *resets_at, limits, now)),
        Ending::Halt { reason } => {
            let provider = state.providers.entry(name.to_owned()).or_default();
            provider.halted = Some(reason.clone());
            Some(format!("{name} needs attention: {reason}."))
        }
        _ => None,
    }
}

/// Keeps the provider called `name` from starting work until its usage limit resets.
///
/// Too many limits in a row halt it until a person looks. Returns a sentence that says what was done.
pub fn pause_provider(
    state: &mut State,
    name: &str,
    resets_at: Option<Timestamp>,
    limits: &Limits,
    now: Timestamp,
) -> String {
    let provider = state.providers.entry(name.to_owned()).or_default();
    let known = provider.paused_until.filter(|until| *until > now);
    let until = match (resets_at, known) {
        (Some(reset), _) if reset > now => reset + minutes(limits.quota_margin_minutes),
        (_, Some(until)) => until,
        _ => now + minutes(step(&limits.quota_backoff_minutes, provider.quota_strikes)),
    };
    let until = known.map_or(until, |known| known.max(until));
    // Sessions that ran next to each other all hit the same limit.
    if known.is_none() {
        provider.quota_strikes += 1;
    }
    provider.paused_until = Some(until);
    if provider.quota_strikes >= limits.quota_strikes {
        provider.halted = Some(format!("{} usage limits in a row", provider.quota_strikes));
        return format!("{name} reached its usage limit too often and needs attention.");
    }
    format!(
        "{name} reached its usage limit and waits until {}.",
        local(until)
    )
}

/// Returns the entry of `steps` for the given number of earlier waits. The last one repeats.
fn step(steps: &[u32], earlier: u32) -> u32 {
    let index = usize::try_from(earlier).unwrap_or(usize::MAX);
    steps.get(index).or(steps.last()).copied().unwrap_or(60)
}

/// Moves `task` to its next status after an attempt ended.
fn apply_to_task(
    task: &mut Task,
    ending: Ending,
    gaps: &[String],
    provider_note: Option<String>,
    limits: &Limits,
    now: Timestamp,
) {
    if !matches!(ending, Ending::Transient { .. }) {
        task.transient_failures = 0;
    }
    if !matches!(ending, Ending::NeverStarted { .. }) {
        task.launch_failures = 0;
    }
    task.not_before = None;
    match ending {
        Ending::Report(result) if gaps.is_empty() && result.status == ClaimedStatus::Done => {
            task.status = TaskStatus::Done;
            task.resume_note = None;
            task.outcome = result.summary;
        }
        Ending::Report(result) => {
            let reason = if gaps.is_empty() {
                result.summary.clone()
            } else {
                format!("The result was not accepted. {}", gaps.join(" "))
            };
            let stuck = result.status == ClaimedStatus::Blocked;
            let end = if stuck {
                TaskStatus::Blocked
            } else {
                TaskStatus::Partial
            };
            let repairable = matches!(result.failure, FailureKind::None | FailureKind::Technical);
            repair_or_end(task, &reason, repairable, end);
        }
        Ending::Crash { detail } => repair_or_end(task, &detail, true, TaskStatus::Partial),
        Ending::Quota { .. } | Ending::Halt { .. } => {
            task.status = TaskStatus::Pending;
            task.resume_note = Some(
                "The previous session was cut off by the provider in the middle of the work."
                    .to_owned(),
            );
            task.outcome = provider_note.unwrap_or_default();
        }
        Ending::Transient { detail } => {
            let earlier = usize::try_from(task.transient_failures).unwrap_or(usize::MAX);
            match limits.transient_backoff_minutes.get(earlier) {
                Some(wait) => {
                    let until = now + minutes(*wait);
                    task.transient_failures += 1;
                    task.status = TaskStatus::Pending;
                    task.not_before = Some(until);
                    task.resume_note =
                        Some("The previous session ended on a temporary service error.".to_owned());
                    task.outcome = format!(
                        "Temporary service error, trying again at {}. {detail}",
                        local(until)
                    );
                }
                None => {
                    task.transient_failures = 0;
                    repair_or_end(task, &detail, true, TaskStatus::Partial);
                }
            }
        }
        Ending::NeverStarted { detail } => {
            task.launch_failures += 1;
            if task.launch_failures >= LAUNCH_FAILURES {
                task.status = TaskStatus::Blocked;
                task.outcome = format!(
                    "The agent could not be started {LAUNCH_FAILURES} times in a row. {detail}"
                );
            } else {
                task.status = TaskStatus::Pending;
                task.outcome = format!("The agent was not started. {detail}");
            }
        }
        Ending::Cancelled => {
            task.status = TaskStatus::Partial;
            task.outcome =
                "Ended in the middle of the work, because the run was cancelled.".to_owned();
        }
        Ending::Shutdown => {
            task.status = TaskStatus::Pending;
            task.resume_note = Some(
                "The user ended the previous session in the middle of the work, together with ettin."
                    .to_owned(),
            );
            task.outcome =
                "You stopped all agents, so it goes on when ettin runs again.".to_owned();
        }
    }
}

/// Gives `task` its automatic repair if `repairable` and unused, and ends it as `end` otherwise.
fn repair_or_end(task: &mut Task, reason: &str, repairable: bool, end: TaskStatus) {
    if repairable && task.repairs < AUTOMATIC_REPAIRS {
        task.repairs += 1;
        task.status = TaskStatus::Pending;
        task.resume_note = Some(format!("This is the only automatic repair. {reason}"));
        task.outcome = format!("One repair follows. {reason}");
    } else {
        task.status = end;
        task.outcome = reason.to_owned();
    }
}

/// Returns the run called `id` for editing.
fn run_mut<'a>(state: &'a mut State, id: &str) -> Result<&'a mut Run, EngineError> {
    state
        .runs
        .get_mut(id)
        .ok_or_else(|| EngineError::UnknownRun(id.to_owned()))
}

/// Returns the run called `id` for editing, unless it was cancelled.
fn open_run_mut<'a>(state: &'a mut State, id: &str) -> Result<&'a mut Run, EngineError> {
    let run = run_mut(state, id)?;
    if run.control == RunControl::Cancelled {
        return Err(EngineError::Cancelled(run.id.clone()));
    }
    Ok(run)
}

/// Returns a task for editing.
fn task_mut<'a>(state: &'a mut State, run: &str, task: &str) -> Result<&'a mut Task, EngineError> {
    run_mut(state, run)?
        .task_mut(task)
        .ok_or_else(|| EngineError::UnknownTask {
            run: run.to_owned(),
            task: task.to_owned(),
        })
}
