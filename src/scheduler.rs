//! The process that applies the rules of [`crate::engine`] to the real world.
//!
//! Every change goes through `Scheduler::commit()`, which saves it before anything acts on it.
//! [`Scheduler::observe`], [`Scheduler::reserve`] and [`Scheduler::launch`] are separate steps, so a
//! test can stop between any two of them, like a crash would.

use crate::adapter::{self, Job, Session};
use crate::claim::{self, Claim};
use crate::clock::{Clock, minutes};
use crate::config::{ConfigError, Home, Preferences, Provider, Settings};
use crate::engine::{self, Arrangement, EngineError};
use crate::evidence;
use crate::files;
use crate::handoff::{self, Plan, Refused};
use crate::host::{self, Exit, Launch};
use crate::ipc::{self, Call, ErrorCode, Reply, Request};
use crate::model::{
    Access, Attempt, CheckCommand, Ending, Machine, Phase, ProcessIdentity, Run, RunControl, State,
    StopReason, TaskSpec, WorkerResult,
};
use crate::process;
use crate::report::{self, RunView};
use crate::snapshot;
use crate::store::{Store, StoreError};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

/// How long a host process may take to claim its attempt.
const CLAIM_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a new background process may take to answer.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// How often running attempts are looked at.
const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// The longest sleep without work. It keeps wake times right after the computer slept.
const IDLE_INTERVAL: Duration = Duration::from_secs(30);

/// Why the scheduler can't start or continue.
#[derive(Debug, thiserror::Error)]
pub enum SchedulerError {
    /// Another scheduler uses the same home folder.
    #[error("another scheduler is already running")]
    AlreadyRunning,
    /// The settings aren't usable.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The database isn't usable.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// A file or process operation failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// The outcome of a submission: the IDs of new runs, and all runs in the order they were added.
type Batch = (Vec<String>, Vec<RunView>);

/// The owner of all runs, attempts and locks.
pub struct Scheduler {
    /// The folder with all files.
    home: Home,
    /// The source of the current time.
    clock: Clock,
    /// The ettin program, which also contains the host.
    program: PathBuf,
    /// The settings read at the start.
    settings: Settings,
    /// The database.
    store: Store,
    /// The saved state. It only changes through [`Scheduler::commit`].
    state: State,
    /// The hosts started by this process that haven't claimed their attempt yet.
    launched: BTreeMap<String, (Child, Instant)>,
    /// How much of each output file was searched already.
    searched: BTreeMap<String, u64>,
    /// Whether current work finishes but nothing new starts.
    draining: bool,
    /// Whether current work is ended too.
    ending: bool,
    /// The removed projects whose files couldn't be moved yet.
    kept: BTreeSet<String>,
    /// Whether the computer is being kept awake.
    awake: bool,
    /// Held for the lifetime of the scheduler. Windows releases it after a crash.
    _lock: File,
}

impl Scheduler {
    /// Opens the scheduler of `home`. The `program` is the ettin executable that hosts attempts.
    ///
    /// # Errors
    ///
    /// Returns an error if another scheduler is running, or the settings or the database can't be used.
    pub fn open(home: Home, clock: Clock, program: PathBuf) -> Result<Self, SchedulerError> {
        fs::create_dir_all(home.path())?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(home.lock())?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(SchedulerError::AlreadyRunning),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        let settings = home.settings()?;
        let store = Store::open(&home.database())?;
        let state = store.load()?;
        Ok(Self {
            home,
            clock,
            program,
            settings,
            store,
            state,
            launched: BTreeMap::new(),
            searched: BTreeMap::new(),
            draining: false,
            ending: false,
            kept: BTreeSet::new(),
            awake: false,
            _lock: lock,
        })
    }

    /// Returns the saved state.
    pub fn state(&self) -> &State {
        &self.state
    }

    /// Returns the folder of the attempt with `id`.
    fn attempt_folder(&self, id: &str) -> PathBuf {
        let run = id.split('/').next().unwrap_or(id);
        let project = self.state.runs.get(run).map(|run| run.project.as_str());
        // Runs are never removed, so an attempt always has one.
        self.home.attempt(project.unwrap_or_default(), id)
    }

    /// Applies `change` to a copy of the state, saves the difference and only then keeps it.
    fn commit<R>(&mut self, change: impl FnOnce(&mut State) -> R) -> Result<R, StoreError> {
        let mut after = self.state.clone();
        let result = change(&mut after);
        if after == self.state {
            return Ok(result);
        }
        let now = self.clock.now();
        let events = report::changes(&self.state, &after);
        self.store.save(&self.state, &after, &events, now)?;
        for event in &events {
            tracing::info!("{event}");
        }
        let before = std::mem::replace(&mut self.state, after);
        for run in self
            .state
            .runs
            .values()
            .filter(|run| before.runs.get(&run.id) != Some(run))
        {
            // The database is the truth. A report that can't be written must not stop the work.
            if let Err(error) = files::write_atomic(
                &self.home.report(&run.project, &run.id),
                report::render(&self.state, run, now),
            ) {
                tracing::warn!(run = run.id, %error, "Could not write a report.");
            }
        }
        Ok(result)
    }

    /// Does everything that is due now.
    ///
    /// # Errors
    ///
    /// Returns an error if a change can't be saved. The scheduler has to stop then.
    pub fn tick(&mut self) -> Result<(), StoreError> {
        self.observe()?;
        self.remove_closed()?;
        if !self.draining {
            self.look_outside()?;
            for id in self.reserve()? {
                self.launch(&id)?;
            }
        }
        Ok(())
    }

    /// Finds out whether a program outside of ettin needs the machine.
    fn look_outside(&mut self) -> Result<(), StoreError> {
        let names = &self.settings.machine.heavy_programs;
        let program = if names.is_empty() || !engine::needs_free_machine(&self.state) {
            None
        } else {
            match process::find_program(names) {
                Ok(found) => found.map(|(name, pid)| format!("{name} (process {pid})")),
                Err(error) => {
                    // Doubt keeps heavy work back, because two heavy jobs at once can ruin both.
                    tracing::warn!(%error, "Could not list the running programs.");
                    Some("a program that can't be identified".to_owned())
                }
            }
        };
        self.commit(|state| state.outside_program = program)
    }

    /// Compares every open attempt with its files and its process.
    ///
    /// This is also the whole recovery after a restart.
    ///
    /// # Errors
    ///
    /// Returns an error if a change can't be saved.
    pub fn observe(&mut self) -> Result<(), StoreError> {
        let open: Vec<Attempt> = self.state.open_attempts().cloned().collect();
        for attempt in open {
            match attempt.phase {
                Phase::Reserved => self.observe_reserved(&attempt)?,
                Phase::Running { host, stop } => self.observe_running(&attempt, host, stop)?,
                Phase::Finished { .. } => {}
            }
        }
        Ok(())
    }

    /// Finds out whether a host claimed `attempt`, and withdraws it when none will.
    fn observe_reserved(&mut self, attempt: &Attempt) -> Result<(), StoreError> {
        let id = attempt.id();
        let folder = self.attempt_folder(&id);
        let mut claim = claim::read(&folder);
        if let Ok(None) = claim {
            if let Some((child, since)) = self.launched.get_mut(&id)
                && since.elapsed() < CLAIM_TIMEOUT
                && matches!(child.try_wait(), Ok(None))
            {
                return Ok(());
            }
            // Either a restart lost track of the host or it failed. It can't start after this.
            claim = claim::take(&folder, Claim::Withdrawn).map(Some);
        }
        match claim {
            Ok(Some(Claim::Host(host))) => {
                self.launched.remove(&id);
                self.commit(|state| engine::mark_running(state, &id, host))?;
                self.observe_running(attempt, host, None)
            }
            Ok(Some(Claim::Withdrawn)) => {
                self.launched.remove(&id);
                let detail = "Its host process never took over.".to_owned();
                self.finish(&id, Ending::NeverStarted { detail }, Vec::new())
            }
            // Without a readable claim the attempt keeps its locks, since a host could be running.
            Ok(None) => Ok(()),
            Err(error) => {
                tracing::warn!(attempt = id, %error, "Could not read or make a claim.");
                Ok(())
            }
        }
    }

    /// Judges `attempt` when its host is gone, and ends the host when it breaks a limit.
    fn observe_running(
        &mut self,
        attempt: &Attempt,
        host: ProcessIdentity,
        stop: Option<StopReason>,
    ) -> Result<(), StoreError> {
        let id = attempt.id();
        if !process::is_alive(host) {
            return self.judge(&id);
        }
        let limit = attempt.reserved_at + minutes(self.settings.limits.attempt_minutes);
        let run = self.state.runs.get(&attempt.run);
        let cancelled = run.is_some_and(|run| run.control == RunControl::Cancelled);
        let reason = if stop.is_some() {
            stop
        } else if cancelled {
            Some(StopReason::Cancelled)
        } else if self.ending {
            Some(StopReason::Shutdown)
        } else if self.find_overage(attempt) {
            Some(StopReason::PaidOverage)
        } else if self.clock.now() >= limit {
            Some(StopReason::TimeLimit)
        } else {
            None
        };
        if let Some(reason) = reason {
            // The reason is saved first, so a crash after this can't turn it into an ordinary failure.
            self.commit(|state| engine::mark_stopping(state, &id, reason))?;
            if let Err(error) = process::terminate(host) {
                tracing::warn!(attempt = id, %error, "Could not end a worker, trying again.");
            }
        }
        Ok(())
    }

    /// Returns true if the output of `attempt` that arrived since the last look shows paid overage.
    fn find_overage(&mut self, attempt: &Attempt) -> bool {
        let Some(provider) = self.settings.providers.get(&attempt.provider) else {
            return false;
        };
        let adapter = adapter::adapter(provider.adapter);
        let stream = host::stream_file(&self.attempt_folder(&attempt.id()));
        let offset = self.searched.entry(attempt.id()).or_default();
        let read = || -> io::Result<Vec<u8>> {
            let mut file = File::open(&stream)?;
            file.seek(SeekFrom::Start(*offset))?;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        // The file appears shortly after the claim, so a missing one is normal.
        let Ok(bytes) = read() else { return false };
        // The last line may still be growing. It is searched again next time.
        let complete = bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |end| end + 1);
        *offset += u64::try_from(complete).unwrap_or(0);
        String::from_utf8_lossy(&bytes[..complete])
            .lines()
            .any(|line| adapter.is_paid_overage(line))
    }

    /// Reads what the ended attempt with `id` left behind and concludes it.
    fn judge(&mut self, id: &str) -> Result<(), StoreError> {
        let Some(attempt) = self.state.attempts.get(id).cloned() else {
            return Ok(());
        };
        let folder = self.attempt_folder(id);
        let session = self.read_session(&attempt);
        let stop = match attempt.phase {
            Phase::Running { stop, .. } => stop,
            Phase::Reserved | Phase::Finished { .. } => None,
        };
        let ending = match (stop, session.ending) {
            (Some(StopReason::PaidOverage), _) => Ending::Quota {
                resets_at: session.overage.flatten(),
            },
            (Some(StopReason::TimeLimit), _) => Ending::Crash {
                detail: "The session was ended at the time limit.".to_owned(),
            },
            (Some(StopReason::Cancelled), _) => Ending::Cancelled,
            (Some(StopReason::Shutdown), _) => Ending::Shutdown,
            (None, ending) => redact_ending(ending),
        };
        let gaps = match &ending {
            Ending::Report(result) => self
                .find_gaps(&attempt, result)
                .unwrap_or_else(|error| vec![format!("The evidence can't be read: {error}.")]),
            _ => Vec::new(),
        };
        if let Ending::Report(result) = &ending
            && let Err(error) = files::write_json(&folder.join("result.json"), result)
        {
            tracing::warn!(attempt = id, %error, "Could not write a result file.");
        }
        // A session can finish before anyone notices that it cost extra. The next one must wait.
        let overage = session.overage.filter(|_| stop.is_none());
        self.finish(id, ending, gaps)?;
        if let Some(resets_at) = overage {
            let (limits, now) = (self.settings.limits.clone(), self.clock.now());
            self.commit(|state| {
                engine::pause_provider(state, &attempt.provider, resets_at, &limits, now)
            })?;
        }
        Ok(())
    }

    /// Reads the output of an ended attempt with the adapter of its provider.
    fn read_session(&self, attempt: &Attempt) -> Session {
        let folder = self.attempt_folder(&attempt.id());
        let crash = |detail: &str| Session {
            ending: Ending::Crash {
                detail: detail.to_owned(),
            },
            overage: None,
        };
        let Some(provider) = self.settings.providers.get(&attempt.provider) else {
            return crash("The provider was removed from the settings.");
        };
        let read = |path| {
            fs::read(path)
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                .unwrap_or_default()
        };
        let stream = read(host::stream_file(&folder));
        match files::read_json::<Exit>(&host::exit_file(&folder)) {
            Ok(Some(exit)) => {
                let stderr = read(host::stderr_file(&folder));
                adapter::adapter(provider.adapter).read_session(&stream, &stderr, &exit)
            }
            Ok(None) => {
                // The host was cut off. Only the overage signal still matters.
                let exit = Exit::Code(None);
                let overage = adapter::adapter(provider.adapter)
                    .read_session(&stream, "", &exit)
                    .overage;
                Session {
                    overage,
                    ..crash("The host process ended before the session did.")
                }
            }
            Err(error) => crash(&format!("The exit record can't be read: {error}.")),
        }
    }

    /// Returns the reasons not to accept `result`.
    fn find_gaps(&self, attempt: &Attempt, result: &WorkerResult) -> io::Result<Vec<String>> {
        let folder = self.attempt_folder(&attempt.id());
        let missing = || {
            io::Error::new(
                io::ErrorKind::NotFound,
                "the plan or the launch record is missing",
            )
        };
        let task = self
            .state
            .runs
            .get(&attempt.run)
            .and_then(|run| run.task(&attempt.task));
        let launch: Option<Launch> = files::read_json(&host::launch_file(&folder))?;
        let neighbors = engine::neighbors(&self.state, attempt);
        evidence::gaps(
            &folder,
            &task.ok_or_else(missing)?.spec,
            &launch.ok_or_else(missing)?,
            result,
            &neighbors.into_values().flatten().collect(),
        )
    }

    /// Records the end of the attempt with `id`.
    fn finish(&mut self, id: &str, ending: Ending, gaps: Vec<String>) -> Result<(), StoreError> {
        self.searched.remove(id);
        let (limits, now) = (self.settings.limits.clone(), self.clock.now());
        self.commit(|state| engine::finish(state, id, ending, gaps, &limits, now))
    }

    /// Reserves an attempt for every task that can start and returns their IDs.
    ///
    /// # Errors
    ///
    /// Returns an error if the reservations can't be saved.
    pub fn reserve(&mut self) -> Result<Vec<String>, StoreError> {
        let now = self.clock.now();
        self.commit(|state| engine::reserve_ready(state, now))
    }

    /// Starts the host process of a reserved attempt.
    ///
    /// # Errors
    ///
    /// Returns an error if a change can't be saved. A failed start is recorded and isn't an error.
    pub fn launch(&mut self, id: &str) -> Result<(), StoreError> {
        match self.start_host(id) {
            Ok(child) => {
                self.launched.insert(id.to_owned(), (child, Instant::now()));
                Ok(())
            }
            Err(error) => {
                tracing::warn!(attempt = id, %error, "Could not start an attempt.");
                self.finish(
                    id,
                    Ending::NeverStarted {
                        detail: format!("{error}."),
                    },
                    Vec::new(),
                )
            }
        }
    }

    /// Returns what the checks of `spec` have to lock: their folder, and the machine for heavy work.
    ///
    /// The folder always comes first, so two checks never wait for each other.
    fn check_locks(&self, spec: &TaskSpec) -> BTreeMap<String, Vec<PathBuf>> {
        let locks = |command: &CheckCommand| {
            let mut own = spec.workspaces.iter();
            let folder = own.find(|workspace| workspace.name == command.workspace);
            let folder = folder.map(|workspace| {
                let path = workspace.path.to_string_lossy().to_lowercase();
                let digest = files::hex(&Sha256::digest(path));
                self.home.check_lock(&digest[..16])
            });
            let machine = spec.machine != Machine::Light;
            let machine = machine.then(|| self.home.check_lock("machine"));
            folder.into_iter().chain(machine).collect()
        };
        let checks = spec.checks.iter();
        checks
            .map(|(name, command)| (name.clone(), locks(command)))
            .collect()
    }

    /// Writes the files of the attempt with `id` and starts its host.
    fn start_host(&self, id: &str) -> io::Result<Child> {
        let missing =
            |what: &str| io::Error::new(io::ErrorKind::NotFound, format!("the {what} is missing"));
        let attempt = self
            .state
            .attempts
            .get(id)
            .ok_or_else(|| missing("attempt"))?;
        let run = self
            .state
            .runs
            .get(&attempt.run)
            .ok_or_else(|| missing("run"))?;
        let task = run.task(&attempt.task).ok_or_else(|| missing("task"))?;
        let provider = self.settings.providers.get(&attempt.provider);
        let provider = provider.ok_or_else(|| missing("provider in the settings"))?;
        let provider = &Provider {
            model: task.choice.model.clone(),
            effort: task.choice.effort.clone(),
            ..provider.clone()
        };
        let folder = self.attempt_folder(id);
        fs::create_dir_all(&folder)?;
        if !run.snapshot.is_empty() {
            let documents = self.home.documents(&run.project, &run.id);
            snapshot::take(&documents, run.snapshot.iter())?;
        }
        let mut baseline = BTreeMap::new();
        for workspace in task
            .spec
            .workspaces
            .iter()
            .filter(|workspace| workspace.access == Access::Read)
        {
            baseline.insert(workspace.name.clone(), files::fingerprint(workspace)?);
        }
        // Codex lets agents write where they start, so that has to be a folder they may edit.
        let workspaces = &task.spec.workspaces;
        let first = workspaces
            .iter()
            .find(|workspace| workspace.access == Access::Write)
            .or(workspaces.first());
        let directory = first.map_or_else(|| folder.clone(), |first| first.path.clone());
        // It is looked up each time, because updates of an agent can move it.
        let program = provider.program.clone();
        let program = program.or_else(|| adapter::find_program(provider.adapter));
        // Without a program the host reports that it is missing.
        let program = program.unwrap_or_else(|| PathBuf::from(&attempt.provider));
        let job = Job {
            folder: &folder,
            directory: &directory,
            spec: &task.spec,
            provider,
            ettin: &self.program,
        };
        let launch = Launch {
            attempt: id.to_owned(),
            number: attempt.number,
            adapter: provider.adapter,
            program,
            args: adapter::adapter(provider.adapter).arguments(&job),
            directory: directory.clone(),
            workspaces: task.spec.workspaces.clone(),
            checks: task.spec.checks.clone(),
            check_locks: self.check_locks(&task.spec),
            baseline,
            stall_seconds: u64::from(self.settings.limits.stall_minutes) * 60,
        };
        let schema = adapter::schema(&task.spec).to_string();
        files::write_atomic(&host::schema_file(&folder), schema)?;
        files::write_atomic(
            &host::prompt_file(&folder),
            report::prompt(&self.state, run, task),
        )?;
        files::write_json(&host::launch_file(&folder), &launch)?;
        Command::new(&self.program)
            .arg("host")
            .arg(&folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(process::CREATE_NO_WINDOW)
            .spawn()
    }

    /// Carries out a request of a client.
    ///
    /// # Errors
    ///
    /// Returns an error if a change can't be saved. Refused requests are ordinary replies.
    pub fn handle(&mut self, request: Request) -> Result<Reply, StoreError> {
        let now = self.clock.now();
        if let Some(reply) = report::answer(&self.state, &request, now) {
            return Ok(reply);
        }
        let limits = self.settings.limits.clone();
        let (result, message) = match request {
            Request::Submit { text, by } => {
                return Ok(match self.submit(&[text], &by, false)? {
                    Ok((created, mut runs)) => Reply::Submitted {
                        created: !created.is_empty(),
                        run: runs.remove(0),
                    },
                    Err(reply) => reply,
                });
            }
            Request::SubmitAll { texts, by } => {
                return Ok(self.submit(&texts, &by, false)?.map_or_else(
                    |reply| reply,
                    |(created, runs)| Reply::Batch { created, runs },
                ));
            }
            Request::Check { texts } => {
                return Ok(self.submit(&texts, "check", true)?.map_or_else(
                    |reply| reply,
                    |(created, runs)| Reply::Batch { created, runs },
                ));
            }
            Request::SetAutomatic { project, automatic } => {
                self.commit(|state| engine::set_automatic(state, &project, automatic))?;
                let how = if automatic {
                    "start by themselves"
                } else {
                    "wait for your OK"
                };
                (
                    Ok(()),
                    format!("New handoffs of '{project}' {how} from now on."),
                )
            }
            // The pipe only lets the dashboard through with this one.
            Request::SetStopped { project, stopped } => {
                self.commit(|state| engine::set_stopped(state, &project, stopped))?;
                let message = if stopped {
                    format!("'{project}' is stopped. What already runs finishes first.")
                } else {
                    format!("'{project}' is started.")
                };
                (Ok(()), message)
            }
            // The pipe only lets the dashboard through with this one.
            Request::SetGroup { project, group } => {
                let message = match &group {
                    Some(group) => format!("'{project}' is in the group '{group}' now."),
                    None => format!("'{project}' is in no group now."),
                };
                self.commit(|state| engine::set_group(state, &project, group))?;
                (Ok(()), message)
            }
            // The pipe only lets the dashboard through with this one.
            Request::RemoveProject { project } => return self.remove_project(&project),
            Request::Pause { run, row } => {
                let (control, more) = if row {
                    (RunControl::Barrier, "Nothing behind it in its row starts.")
                } else {
                    (RunControl::Paused, "Its row goes on without it.")
                };
                let message = format!("Handoff '{run}' is on hold. {more}");
                (
                    self.commit(|state| engine::control(state, &run, control))?,
                    message,
                )
            }
            Request::Resume { run } => {
                let message = format!("Handoff '{run}' continues.");
                (
                    self.commit(|state| engine::control(state, &run, RunControl::Active))?,
                    message,
                )
            }
            Request::Cancel { run } => {
                let message = format!("Handoff '{run}' is cancelled.");
                (self.commit(|state| engine::cancel(state, &run))?, message)
            }
            // The pipe only lets the dashboard through with this one.
            Request::Accept { run, task } => {
                let message = format!("Task '{task}' of handoff '{run}' is accepted as it is.");
                (
                    self.commit(|state| engine::accept(state, &run, &task))?,
                    message,
                )
            }
            Request::Retry { run, task, answer } => {
                let message = format!("Task '{task}' of handoff '{run}' will be tried again.");
                (
                    self.commit(|state| {
                        engine::retry(state, &run, &task, answer.as_deref(), &limits)
                    })?,
                    message,
                )
            }
            // The pipe only lets the dashboard through with this one.
            Request::SetParallel { run, parallel } => {
                let message = if parallel {
                    format!("Handoff '{run}' runs at the same time as others.")
                } else {
                    format!("Handoff '{run}' waits for its turn.")
                };
                (
                    self.commit(|state| engine::set_parallel(state, &run, parallel))?,
                    message,
                )
            }
            // The pipe only lets the dashboard through with this one.
            Request::Add { text, place } => return self.add(text, place),
            // The pipe only lets the dashboard through with this one.
            Request::Arrange {
                run,
                provider,
                place,
            } => {
                let known = provider.map(|name| {
                    let known = self.settings.providers.get(&name);
                    (known.map(Provider::default_choice), name)
                });
                if let Some((None, name)) = &known {
                    let problem = format!("there is no provider '{name}'");
                    return Ok(Reply::error(ErrorCode::NotFound, problem));
                }
                let message = format!("Handoff '{run}' has a new place.");
                let place = |state: &mut State| {
                    // Both happen or none, and it can't start in between.
                    let mut after = state.clone();
                    if let Some((Some(default), name)) = known {
                        engine::move_to(&mut after, &run, &name, default, &limits)?;
                    }
                    engine::arrange(&mut after, &run, place)?;
                    *state = after;
                    Ok(())
                };
                (self.commit(place)?, message)
            }
            // The pipe only lets the dashboard through with this one.
            Request::Revise {
                run,
                title,
                brief,
                choice,
            } => {
                let task = self.state.runs.get(&run).and_then(|run| run.tasks.first());
                let known = task.and_then(|task| self.settings.providers.get(&task.spec.provider));
                let default = known.map(Provider::default_choice).unwrap_or_default();
                let choice = choice.map(|choice| (choice, default));
                let message = format!("Handoff '{run}' is changed.");
                (
                    self.commit(|state| engine::revise(state, &run, &title, &brief, choice))?,
                    message,
                )
            }
            // The pipe only lets the dashboard through with this one.
            Request::HandOver {
                run,
                task,
                provider,
            } => {
                let Some(known) = self.settings.providers.get(&provider) else {
                    let problem = format!("there is no provider '{provider}'");
                    return Ok(Reply::error(ErrorCode::NotFound, problem));
                };
                let default = known.default_choice();
                let message = format!("{provider} takes over task '{task}' of handoff '{run}'.");
                (
                    self.commit(|state| {
                        engine::hand_over(state, &run, &task, &provider, default, &limits)
                    })?,
                    message,
                )
            }
            Request::ResumeProvider { provider } => {
                let message = format!("Provider '{provider}' can be used again.");
                (
                    self.commit(|state| engine::resume_provider(state, &provider))?,
                    message,
                )
            }
            // The pipe only lets the dashboard through with this one.
            Request::Approve {
                run,
                digest,
                choices,
            } => {
                let message = format!("Handoff '{run}' is approved.");
                (
                    self.commit(|state| engine::approve(state, &run, &digest, &choices, now))?,
                    message,
                )
            }
            Request::Status => {
                return Ok(Reply::Status {
                    pid: std::process::id(),
                    draining: self.draining,
                });
            }
            Request::Drain => {
                self.draining = true;
                (
                    Ok(()),
                    "The scheduler ends after the current attempts.".to_owned(),
                )
            }
            // The pipe only lets the dashboard through with this one.
            Request::Shutdown => {
                self.draining = true;
                self.ending = true;
                (Ok(()), "All agents are stopped.".to_owned())
            }
            Request::List
            | Request::Show { .. }
            | Request::Report { .. }
            | Request::Attempt { .. } => {
                unreachable!("reading requests were answered above")
            }
        };
        Ok(match result {
            Ok(()) => Reply::Done { message },
            Err(error) => refusal(&error),
        })
    }

    /// Forgets `project`. Its files in the home folder are set aside, and its real folder stays.
    fn remove_project(&mut self, project: &str) -> Result<Reply, StoreError> {
        if let Some(problem) = handoff::id_problem(project) {
            return Ok(Reply::error(ErrorCode::Refused, problem));
        }
        if engine::is_busy(&self.state, project) {
            self.commit(|state| engine::close_project(state, project))?;
            return Ok(Reply::Done {
                message: format!("'{project}' is removed as soon as its agents have stopped."),
            });
        }
        if let Err(error) = self.home.set_aside(project) {
            tracing::warn!(project, %error, "Could not set the files of a project aside.");
            let problem = format!("the files of '{project}' can't be moved: {error}");
            return Ok(Reply::error(ErrorCode::Refused, problem));
        }
        self.commit(|state| engine::remove_project(state, project))?;
        Ok(Reply::Done {
            message: format!("'{project}' is removed. Its own folder is untouched."),
        })
    }

    /// Removes the projects that only waited for their agents to end.
    fn remove_closed(&mut self) -> Result<(), StoreError> {
        let projects = self.state.projects.iter();
        let closed: Vec<String> = projects
            .filter(|(name, project)| project.leaving && !engine::is_busy(&self.state, name))
            .map(|(name, _)| name.clone())
            .collect();
        for project in closed {
            match self.home.set_aside(&project) {
                Ok(()) => self.commit(|state| engine::remove_project(state, &project))?,
                // Another program may still use a file, so it is tried again.
                Err(error) => {
                    if self.kept.insert(project.clone()) {
                        tracing::warn!(project, %error, "Could not set the files of a project aside.");
                    }
                }
            }
        }
        Ok(())
    }

    /// Adds the handoffs in `texts`, submitted by `by`, or none of them if one is refused.
    ///
    /// With `only_check` nothing is added at all.
    fn submit(
        &mut self,
        texts: &[String],
        by: &str,
        only_check: bool,
    ) -> Result<Result<Batch, Reply>, StoreError> {
        let now = self.clock.now();
        let mut plans = match self.read_handoffs(texts, by) {
            Ok(plans) => plans,
            Err(refused) => return Ok(Err(Reply::error(ErrorCode::Refused, refused.to_string()))),
        };
        // The rules decide on a copy first, so a conflict leaves no files behind.
        for (index, plan) in (0..).zip(&mut plans) {
            // Runs of one batch would otherwise lose their order.
            plan.run.submitted_at = now + jiff::SignedDuration::from_nanos(index);
        }
        let mut after = self.state.clone();
        let mut created = Vec::new();
        for plan in &plans {
            match engine::submit_and_start(&mut after, plan.run.clone(), now) {
                Ok(true) => created.push(plan.run.id.clone()),
                Ok(false) => {}
                Err(error) => return Ok(Err(refusal(&error))),
            }
        }
        if !only_check {
            for plan in plans.iter().filter(|plan| created.contains(&plan.run.id)) {
                if let Err(error) = self.save_handoff(plan) {
                    let problem = format!("the handoff can't be saved: {error}");
                    return Ok(Err(Reply::error(ErrorCode::Refused, problem)));
                }
            }
            self.commit(|state| state.clone_from(&after))?;
        }
        let view = |plan: &Plan| report::view(&after, &after.runs[&plan.run.id], now);
        Ok(Ok((created, plans.iter().map(view).collect())))
    }

    /// Submits the handoff in `text` for the person in front of the window, who also approves it.
    fn add(&mut self, text: String, mut place: Arrangement) -> Result<Reply, StoreError> {
        let now = self.clock.now();
        let run = match self.submit(&[text], "you", false)? {
            Ok((_, mut runs)) => runs.remove(0),
            Err(reply) => return Ok(reply),
        };
        place.name(&run.id);
        let choices = BTreeMap::new();
        let done = self.commit(|state| {
            engine::arrange(state, &run.id, place)?;
            engine::approve(state, &run.id, &run.digest, &choices, now)
        })?;
        Ok(match done {
            Ok(()) => Reply::Submitted {
                created: true,
                run: report::view(&self.state, &self.state.runs[&run.id], now),
            },
            Err(error) => refusal(&error),
        })
    }

    /// Reads several handoffs and returns their plans, each one after those that it waits for.
    fn read_handoffs(&self, texts: &[String], by: &str) -> Result<Vec<Plan>, Refused> {
        let mut plans = Vec::new();
        let mut problems = Vec::new();
        for (index, text) in texts.iter().enumerate() {
            match self.read_handoff(text, by) {
                Ok(plan) => plans.push(plan),
                Err(Refused(found)) if texts.len() == 1 => problems.extend(found),
                Err(Refused(found)) => {
                    let id = handoff::parse(text).map(|handoff| format!("'{}'", handoff.id));
                    let name = id.unwrap_or_else(|_| format!("number {}", index + 1));
                    let found = found.into_iter();
                    problems.extend(found.map(|problem| format!("handoff {name}: {problem}")));
                }
            }
        }
        if !problems.is_empty() {
            return Err(Refused(problems));
        }
        handoff::order(plans, &self.state)
    }

    /// Saves the text and the documents of a new run, before anything refers to them.
    fn save_handoff(&self, plan: &Plan) -> io::Result<()> {
        let Plan {
            run,
            documents,
            text,
        } = plan;
        // Only a crash right before the run was saved leaves an older copy behind.
        match fs::remove_dir_all(&documents.folder) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        for (path, content) in &documents.files {
            files::write_atomic(&documents.folder.join(path), content)?;
        }
        files::write_atomic(&self.home.handoff(&run.project, &run.id), text)
    }

    /// Reads and resolves a handoff with the current settings of its project.
    fn read_handoff(&self, text: &str, by: &str) -> Result<Plan, Refused> {
        let handoff = handoff::parse(text)?;
        // Both names become folders, so they are checked before they are used.
        let ids = [&handoff.project, &handoff.id];
        let problems: Vec<String> = ids
            .into_iter()
            .filter_map(|id| handoff::id_problem(id))
            .collect();
        if !problems.is_empty() {
            return Err(Refused(problems));
        }
        let project = self
            .home
            .project(&handoff.project)
            .map_err(|error| Refused(vec![error.to_string()]))?;
        let providers = &self.settings.providers;
        let folder = self.home.documents(&handoff.project, &handoff.id);
        let documents = handoff::read_documents(&handoff, &project, folder)?;
        let now = self.clock.now();
        let run = handoff::resolve(handoff, &project, providers, &documents, by, now)?;
        self.refuse_own_files(&run, &documents.folder)?;
        Ok(Plan {
            run,
            documents,
            text: text.to_owned(),
        })
    }

    /// Refuses a run that could reach the files of the scheduler, which decide what is true.
    ///
    /// Only the copies in `documents` are meant to be read.
    fn refuse_own_files(&self, run: &Run, documents: &Path) -> Result<(), Refused> {
        let workspaces = run.tasks.iter().flat_map(|task| &task.spec.workspaces);
        let names: BTreeSet<&str> = workspaces
            .filter(|workspace| workspace.path != documents)
            .filter(|workspace| self.home.overlaps(&workspace.path))
            .map(|workspace| workspace.name.as_str())
            .collect();
        if names.is_empty() {
            return Ok(());
        }
        let problem =
            |name| format!("workspace '{name}' contains or is part of ettin's own folder");
        Err(Refused(names.into_iter().map(problem).collect()))
    }

    /// Works until a client asks to drain and the current attempts are done.
    ///
    /// # Errors
    ///
    /// Returns an error if a change can't be saved.
    pub fn run(&mut self, calls: &Receiver<Call>) -> Result<(), StoreError> {
        loop {
            self.tick()?;
            self.stay_awake();
            let busy = self.state.open_attempts().next().is_some();
            if self.draining && !busy {
                return Ok(());
            }
            let wait = if busy {
                POLL_INTERVAL
            } else {
                self.idle_time()
            };
            match calls.recv_timeout(wait) {
                Ok(call) => {
                    let reply = self.handle(call.request)?;
                    // The client may have given up, which changes nothing here.
                    let _ = call.reply.send(reply);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => self.draining = true,
            }
        }
    }

    /// Keeps the computer awake while there is work, if a person wants that.
    ///
    /// Windows ties this to the calling thread and ends it together with the scheduler.
    fn stay_awake(&mut self) {
        let wanted = engine::has_work(&self.state, self.clock.now())
            && self.home.preferences().map_or_else(
                |error| {
                    tracing::warn!(%error, "Could not read the preferences, using the default.");
                    Preferences::default().keep_awake
                },
                |preferences| preferences.keep_awake,
            );
        if wanted != self.awake {
            self.awake = wanted;
            process::keep_awake(wanted);
        }
    }

    /// Returns how long to sleep when no attempt is open.
    fn idle_time(&self) -> Duration {
        let now = self.clock.now();
        let wake = engine::next_wake(&self.state, now);
        let until = wake.and_then(|wake| Duration::try_from(wake.duration_since(now)).ok());
        until.unwrap_or(IDLE_INTERVAL).min(IDLE_INTERVAL)
    }
}

/// Opens the scheduler of `home`, answers clients and works until it is drained.
///
/// # Errors
///
/// Returns an error if the scheduler can't start or a change can't be saved.
pub fn serve(home: Home, program: PathBuf) -> Result<(), SchedulerError> {
    let dashboard = Home::dashboard_of(&program);
    let mut scheduler = Scheduler::open(home.clone(), Clock::System, program)?;
    let calls = ipc::listen(&home, dashboard)?;
    tracing::info!("The scheduler started.");
    scheduler.run(&calls)?;
    tracing::info!("The scheduler ended.");
    Ok(())
}

/// Starts the scheduler of `home` as a background process and waits until it answers.
///
/// Returns false if one was running already.
///
/// # Errors
///
/// Returns an error if the process can't be started or doesn't answer in time.
pub fn start_background(home: &Home, program: &Path) -> io::Result<bool> {
    fs::create_dir_all(home.path())?;
    if ipc::call(home, &Request::Status)?.is_some() {
        return Ok(false);
    }
    // Terminals and agents can end everything they started, so the scheduler has to leave their job.
    let child = Command::new(program)
        .arg("--home")
        .arg(home.path())
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(process::CREATE_NO_WINDOW | process::CREATE_BREAKAWAY_FROM_JOB)
        .spawn();
    let mut child = child.map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => io::Error::other(
            "this terminal doesn't let programs outlive it, run 'ettin serve' in another one",
        ),
        _ => error,
    })?;
    let started = Instant::now();
    while started.elapsed() < START_TIMEOUT {
        thread::sleep(Duration::from_millis(100));
        if ipc::call(home, &Request::Status)?.is_some() {
            return Ok(true);
        }
        if child.try_wait()?.is_some() {
            break;
        }
    }
    let log = home.log();
    Err(io::Error::other(format!(
        "the scheduler did not start, see {}",
        log.display()
    )))
}

/// Returns `ending` without secrets.
fn redact_ending(ending: Ending) -> Ending {
    match ending {
        Ending::Report(result) => {
            let clean = serde_json::to_value(&result).and_then(|mut value| {
                files::redact_json(&mut value);
                serde_json::from_value(value)
            });
            match clean {
                Ok(result) => Ending::Report(result),
                Err(error) => Ending::Crash {
                    detail: format!("The result can't be stored: {error}."),
                },
            }
        }
        Ending::Halt { reason } => Ending::Halt {
            reason: shorten(&reason),
        },
        Ending::Transient { detail } => Ending::Transient {
            detail: shorten(&detail),
        },
        Ending::Crash { detail } => Ending::Crash {
            detail: shorten(&detail),
        },
        Ending::NeverStarted { detail } => Ending::NeverStarted {
            detail: shorten(&detail),
        },
        Ending::Quota { .. } | Ending::Cancelled | Ending::Shutdown => ending,
    }
}

/// Returns the start of `text` without secrets, short enough for a table.
fn shorten(text: &str) -> String {
    files::redact(text).chars().take(400).collect()
}

/// Returns the reply for a request that the rules refuse.
fn refusal(error: &EngineError) -> Reply {
    let code = match error {
        EngineError::UnknownRun(_)
        | EngineError::UnknownTask { .. }
        | EngineError::UnknownProvider(_) => ErrorCode::NotFound,
        EngineError::DifferentPlan(_)
        | EngineError::ApprovalMismatch(_)
        | EngineError::NotRetryable { .. }
        | EngineError::NotAcceptable { .. }
        | EngineError::Cancelled(_)
        | EngineError::Started(_)
        | EngineError::SeveralTasks(_)
        | EngineError::RetriesUsed(_) => ErrorCode::Conflict,
        EngineError::BadChoice(_) | EngineError::Circle(_) => ErrorCode::Refused,
    };
    Reply::error(code, error.to_string())
}
