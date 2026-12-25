//! The part of the dashboard that waits: for the database, the scheduler and files.
//!
//! It runs on its own thread, so the window never freezes. It only reads the database. Every change
//! to a run is a request to the scheduler, like that of any other client.

use crate::adapter::{self, Model, Step};
use crate::config::{Home, Preferences, Provider};
use crate::desktop::Desktop;
use crate::engine::Arrangement;
use crate::evidence::{self, CheckRecord};
use crate::files;
use crate::host;
use crate::ipc::{self, Reply, Request};
use crate::model::{ModelChoice, State};
use crate::scheduler;
use crate::setup::{self, Agent, Choice, Search, Wish};
use crate::store::{Store, StoreError};
use crate::update::{Installation, Package, UpdateError, Version};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

/// How often the database and the scheduler are looked at.
const REFRESH_INTERVAL: Duration = Duration::from_millis(500);

/// The most output of an attempt that is read.
const OUTPUT_LIMIT: u64 = 2 * 1024 * 1024;

/// What the window can ask for.
#[derive(Debug)]
pub enum Command {
    /// Send a request to the scheduler.
    Send(Request),
    /// Send several requests that belong together, up to the first one that fails.
    Change(Vec<Request>),
    /// Add what a person described, and approve it at once.
    Add(Wish, Arrangement),
    /// Add a complete handoff, which still needs an approval.
    AddText(String),
    /// Add the project and the handoffs for a first try.
    Practice,
    /// Start the scheduler in the background.
    StartScheduler,
    /// End all agents and the scheduler.
    Shutdown,
    /// Look for agents on this computer.
    FindAgents,
    /// Write the first settings with these agents and start the scheduler.
    SaveSettings(BTreeMap<String, Choice>),
    /// Register a project.
    AddProject {
        /// Its ID.
        id: String,
        /// Its folder.
        folder: PathBuf,
        /// Whether handoffs of agents start without asking.
        automatic: bool,
    },
    /// Open the folder with everything about the installation.
    OpenFolder,
    /// Look for a new version and install it.
    CheckForUpdate,
    /// Save what a person chose in the settings.
    SavePreference(Preference),
    /// Decide whether ettin starts with Windows.
    StartWithWindows(bool),
    /// Remember whether the window is hidden, so that an update doesn't open one.
    Hidden(bool),
    /// Watch the files of an attempt, or none.
    Watch(Option<Watched>),
}

/// An attempt on the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watched {
    /// The project of its run.
    pub project: String,
    /// Its ID.
    pub attempt: String,
    /// The provider that runs it.
    pub provider: String,
}

/// One preference with its new value.
///
/// Only one at a time is sent, because the window may not know yet what it changed a moment ago.
#[derive(Debug, Clone, Copy)]
pub enum Preference {
    /// See [`Preferences::keep_in_tray`].
    KeepInTray(bool),
    /// See [`Preferences::keep_awake`].
    KeepAwake(bool),
    /// See [`Preferences::introduce_to_agents`].
    IntroduceToAgents(bool),
}

/// Whether a scheduler answers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Connection {
    /// Nobody asked yet.
    #[default]
    Unknown,
    /// No scheduler is running.
    Off,
    /// The scheduler works.
    Running,
    /// The scheduler ends after the current attempts.
    Draining,
}

/// How far the update to a new version is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateStage {
    /// These programs were not installed, so they are never replaced.
    #[default]
    Unavailable,
    /// The latest release is being looked up and downloaded.
    Checking,
    /// There is no newer version.
    Latest,
    /// The new version waits until no agent is running.
    Waiting(Version),
    /// The programs are being replaced.
    Installing(Version),
    /// The new version is open in its own window, so this one can close.
    Installed(Version),
    /// It didn't work, for the given reason.
    Failed(String),
}

/// The files of an attempt that are worth showing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttemptFiles {
    /// The ID of the attempt.
    pub attempt: String,
    /// Its checks, oldest first.
    pub checks: Vec<CheckRecord>,
    /// What the agent said and did, without secrets.
    pub steps: Vec<Step>,
    /// What the program of the agent complained about.
    pub errors: String,
}

/// What the settings dialog shows, apart from the saved state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// What a person chose before.
    pub preferences: Preferences,
    /// Whether ettin starts with Windows, or `None` if these programs can't.
    pub starts_with_windows: Option<bool>,
    /// The IDs of all projects.
    pub projects: Vec<String>,
    /// The names of all providers.
    pub providers: Vec<String>,
    /// The model that each provider uses unless somebody says otherwise.
    pub defaults: BTreeMap<String, ModelChoice>,
}

/// News for the window.
#[derive(Debug)]
pub enum Update {
    /// The database changed.
    State(Box<State>),
    /// The scheduler came, went or began to drain.
    Connection(Connection),
    /// There are no settings yet, or there are now.
    NeedsSetup(bool),
    /// The settings or the projects changed.
    Options(Options),
    /// The models of each provider are known.
    Models(BTreeMap<String, Vec<Model>>),
    /// The search for agents ended.
    Agents(Vec<Agent>),
    /// The update got further.
    Stage(UpdateStage),
    /// The watched files changed.
    Files(AttemptFiles),
    /// A command was carried out.
    Success(String),
    /// All agents are ending, and so is the scheduler.
    Ended,
    /// The oldest [`Command::Change`] without an answer was carried out or refused, and the latest state
    /// says what came of it.
    Settled,
    /// What a person filled in is saved, so its page can close.
    Saved,
    /// Handoffs were added to this project.
    Added(String, Option<String>),
    /// Something failed.
    Failure(String),
}

/// The programs that the dashboard works with.
#[derive(Debug, Clone)]
pub struct Programs {
    /// The ettin executable that can be started.
    pub ettin: PathBuf,
    /// The installed programs that are kept up to date, if there are any.
    pub installation: Option<Installation>,
    /// What these programs may change outside of the home folder, if they are installed.
    pub desktop: Option<Desktop>,
    /// Finds agents for the first settings.
    pub search: Search,
}

/// The connection between the window and its thread. Dropping it ends the thread.
#[derive(Debug)]
pub struct Backend {
    /// Commands to the thread.
    pub commands: Sender<Command>,
    /// News from the thread.
    pub updates: Receiver<Update>,
}

impl Backend {
    /// Starts the thread for `home`.
    ///
    /// `wake` is called after every update, so the window can draw it.
    pub fn start(home: Home, programs: Programs, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (commands, receiver) = mpsc::channel();
        let (sender, updates) = mpsc::channel();
        let mut worker = Worker {
            home,
            program: programs.ettin,
            installation: programs.installation,
            desktop: programs.desktop,
            introduced: false,
            hidden: false,
            options: None,
            search: programs.search,
            needs_setup: false,
            download: None,
            package: None,
            busy: false,
            store: None,
            stamp: None,
            connection: Connection::Unknown,
            watched: None,
            shown: AttemptFiles::default(),
            read: Default::default(),
            problem: None,
            updates: sender,
            wake: Arc::new(wake),
        };
        thread::spawn(move || worker.run(&receiver));
        Self { commands, updates }
    }
}

/// The state of the thread.
struct Worker {
    /// The folder of the installation.
    home: Home,
    /// The ettin executable.
    program: PathBuf,
    /// The installed programs, if these belong to them.
    installation: Option<Installation>,
    /// What may be changed outside of the home folder.
    desktop: Option<Desktop>,
    /// Whether agents were told about this version.
    introduced: bool,
    /// Whether the window is hidden.
    hidden: bool,
    /// The options that were sent last.
    options: Option<Options>,
    /// Finds agents.
    search: Search,
    /// Whether the window was told that there are no settings yet.
    needs_setup: bool,
    /// Where the result of a running download arrives.
    download: Option<Receiver<Result<Option<Package>, UpdateError>>>,
    /// The new version that waits to be installed.
    package: Option<Package>,
    /// Whether an attempt is open.
    busy: bool,
    /// The database, once it exists.
    store: Option<Store>,
    /// The stamp of the state that was sent last.
    stamp: Option<i64>,
    /// The connection that was sent last.
    connection: Connection,
    /// The attempt whose files are shown.
    watched: Option<Watched>,
    /// The files that were sent last.
    shown: AttemptFiles,
    /// The attempt whose output was read last, with the sizes of its files.
    read: (String, [u64; 2]),
    /// The refresh problem that was sent last, so it isn't repeated twice a second.
    problem: Option<String>,
    /// Where news goes.
    updates: Sender<Update>,
    /// Wakes the window.
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Worker {
    /// Works until the window is gone.
    fn run(&mut self, commands: &Receiver<Command>) {
        self.check_for_update();
        loop {
            let result = self.refresh();
            if result.is_ok() {
                self.advance_update();
            }
            let problem = result.err().map(|error| error.to_string());
            if problem != self.problem {
                if let Some(text) = &problem {
                    self.send(Update::Failure(text.clone()));
                }
                self.problem = problem;
            }
            match commands.recv_timeout(REFRESH_INTERVAL) {
                Ok(command) => self.carry_out(command),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Passes news to the window.
    fn send(&self, update: Update) {
        // If the window is gone, the next wait for a command ends the thread.
        let _ = self.updates.send(update);
        (self.wake)();
    }

    /// Sends whatever changed since the last time.
    fn refresh(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let needs_setup = !self.home.settings_file().exists();
        if needs_setup != self.needs_setup {
            self.needs_setup = needs_setup;
            self.send(Update::NeedsSetup(needs_setup));
        }
        self.refresh_connection()?;
        self.refresh_state()?;
        self.refresh_files()?;
        self.refresh_options()
    }

    /// Sends whether the scheduler works, if that changed.
    fn refresh_connection(&mut self) -> io::Result<()> {
        let reply = self.ask_status()?;
        let connection = match reply {
            Some(Reply::Status { draining: true, .. }) => Connection::Draining,
            Some(_) => Connection::Running,
            None => Connection::Off,
        };
        if connection != self.connection {
            self.connection = connection;
            self.send(Update::Connection(connection));
        }
        Ok(())
    }

    /// Sends the options if they changed, and tells agents about ettin after the setup.
    fn refresh_options(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let settings = if self.needs_setup {
            None
        } else {
            Some(self.home.settings()?)
        };
        let providers = settings
            .map(|settings| settings.providers)
            .unwrap_or_default();
        let defaults = providers.iter();
        let defaults = defaults.map(|(name, known)| (name.clone(), known.default_choice()));
        let options = Options {
            preferences: self.home.preferences()?,
            starts_with_windows: self.desktop.as_ref().map(Desktop::starts_with_windows),
            projects: self.home.projects(),
            defaults: defaults.collect(),
            providers: providers.keys().cloned().collect(),
        };
        let known = self.options.as_ref();
        if known.is_none_or(|known| known.providers != options.providers) {
            self.find_models(providers);
        }
        let introduce = options.preferences.introduce_to_agents;
        if self.options.as_ref() != Some(&options) {
            self.options = Some(options.clone());
            self.send(Update::Options(options));
        }
        if introduce && !self.introduced && !self.needs_setup {
            // One attempt is enough. The setting can be switched off and on to try again.
            self.introduced = true;
            if let Some(desktop) = &self.desktop {
                desktop.introduce()?;
            }
        }
        Ok(())
    }

    /// Saves the `changed` preference and applies those that concern other programs.
    fn save_preference(&mut self, changed: Preference) -> io::Result<()> {
        let mut preferences = self.home.preferences().map_err(io::Error::other)?;
        match changed {
            Preference::KeepInTray(value) => preferences.keep_in_tray = value,
            Preference::KeepAwake(value) => preferences.keep_awake = value,
            Preference::IntroduceToAgents(value) => preferences.introduce_to_agents = value,
        }
        let text = toml::to_string(&preferences).map_err(io::Error::other)?;
        files::write_atomic(&self.home.preferences_file(), text)?;
        self.introduced = false;
        match &self.desktop {
            Some(desktop) if !preferences.introduce_to_agents => desktop.withdraw(),
            _ => Ok(()),
        }
    }

    /// Asks the scheduler for its status. Returns `None` if there is none, or it is just ending.
    fn ask_status(&self) -> io::Result<Option<Reply>> {
        // Without a home folder there is no pipe to ask.
        if !self.home.path().exists() {
            return Ok(None);
        }
        match ipc::call(&self.home, &Request::Status) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
                ) =>
            {
                Ok(None)
            }
            other => other,
        }
    }

    /// Sends the state if the database changed.
    fn refresh_state(&mut self) -> Result<(), StoreError> {
        if self.store.is_none() && self.home.database().exists() {
            match Store::open_read_only(&self.home.database()) {
                Ok(store) => self.store = Some(store),
                // After an update the scheduler upgrades it. The window says if that one is off.
                Err(error) if error.is_outdated() => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        let Some(store) = &self.store else {
            return Ok(());
        };
        // The stamp is read first. A change in between is then simply seen again next time.
        let stamp = store.stamp()?;
        if self.stamp != Some(stamp) {
            let state = store.load()?;
            self.busy = state.open_attempts().next().is_some();
            self.stamp = Some(stamp);
            self.send(Update::State(Box::new(state)));
        }
        Ok(())
    }

    /// Starts to look for a new version, unless that is already going on.
    fn check_for_update(&mut self) {
        let Some(installation) = self.installation.clone() else {
            return;
        };
        if self.download.is_some() || self.package.is_some() {
            return;
        }
        self.send(Update::Stage(UpdateStage::Checking));
        let (sender, receiver) = mpsc::channel();
        self.download = Some(receiver);
        thread::spawn(move || {
            // If the window is gone, nobody needs the result.
            let _ = sender.send(installation.download(Version::own()));
        });
    }

    /// Takes the next step of an update, if it is time for one.
    fn advance_update(&mut self) {
        if let Some(result) = self
            .download
            .as_ref()
            .and_then(|found| found.try_recv().ok())
        {
            self.download = None;
            let stage = match result {
                Ok(Some(package)) => {
                    let version = package.version;
                    self.package = Some(package);
                    UpdateStage::Waiting(version)
                }
                Ok(None) => UpdateStage::Latest,
                Err(error) => UpdateStage::Failed(error.to_string()),
            };
            self.send(Update::Stage(stage));
        }
        if self.package.is_none() || self.busy {
            return;
        }
        match self.connection {
            Connection::Unknown | Connection::Draining => {}
            Connection::Running => {
                if let Err(error) = ipc::call(&self.home, &Request::Drain) {
                    self.send(Update::Failure(error.to_string()));
                }
            }
            Connection::Off => self.install_update(),
        }
    }

    /// Installs the new version while no scheduler is running, and brings the scheduler back.
    fn install_update(&mut self) {
        let Some((installation, package)) = self.installation.clone().zip(self.package.take())
        else {
            return;
        };
        let version = package.version;
        self.send(Update::Stage(UpdateStage::Installing(version)));
        // An open database could not be replaced if the old version has to come back.
        self.store = None;
        self.stamp = None;
        let result = installation
            .install(&package)
            .and_then(|()| installation.open_dashboard(version, self.hidden));
        if !self.needs_setup
            && let Err(error) = scheduler::start_background(&self.home, &self.program)
        {
            self.send(Update::Failure(error.to_string()));
        }
        self.send(Update::Stage(match result {
            Ok(()) => UpdateStage::Installed(version),
            Err(error) => UpdateStage::Failed(error.to_string()),
        }));
    }

    /// Sends the watched files if they changed.
    fn refresh_files(&mut self) -> io::Result<()> {
        let Some(watched) = &self.watched else {
            return Ok(());
        };
        let folder = self.home.attempt(&watched.project, &watched.attempt);
        let (stream, errors) = (host::stream_file(&folder), host::stderr_file(&folder));
        let mut current = AttemptFiles {
            attempt: watched.attempt.clone(),
            checks: evidence::records(&folder)?,
            ..self.shown.clone()
        };
        // Long output takes a moment to read, so that only happens when there is more of it.
        let size = |path: &PathBuf| path.metadata().map_or(0, |data| data.len());
        let read = (watched.attempt.clone(), [size(&stream), size(&errors)]);
        if read != self.read {
            let settings = self.home.settings().map_err(io::Error::other)?;
            let output = files::tail(&stream, OUTPUT_LIMIT)?;
            let provider = settings.providers.get(&watched.provider);
            let steps = provider.map(|provider| {
                let adapter = adapter::adapter(provider.adapter);
                let lines = output.lines();
                lines.flat_map(|line| adapter.read_steps(line)).collect()
            });
            current.steps = steps.unwrap_or_default();
            current.errors = files::tail(&errors, OUTPUT_LIMIT)?;
            self.read = read;
        }
        if current != self.shown {
            self.shown = current.clone();
            self.send(Update::Files(current));
        }
        Ok(())
    }

    /// Looks for agents on another thread, since each may take a while to answer.
    fn find_agents(&self) {
        let (search, updates, wake) = (self.search, self.updates.clone(), Arc::clone(&self.wake));
        thread::spawn(move || {
            // If the window is gone, nobody needs the result.
            let _ = updates.send(Update::Agents(setup::find_agents(search)));
            wake();
        });
    }

    /// Asks the agents for their models on another thread, since each may take a while to answer.
    fn find_models(&self, providers: BTreeMap<String, Provider>) {
        let (updates, wake) = (self.updates.clone(), Arc::clone(&self.wake));
        thread::spawn(move || {
            let look = |(name, known): (String, Provider)| {
                let usual = || adapter::find_program(known.adapter);
                let program = known.program.clone().or_else(usual).unwrap_or_default();
                (name, adapter::adapter(known.adapter).models(&program))
            };
            // If the window is gone, nobody needs the result.
            let _ = updates.send(Update::Models(providers.into_iter().map(look).collect()));
            wake();
        });
    }

    /// Writes the first settings and starts the scheduler, which reads them only once.
    fn save_settings(&self, choices: &BTreeMap<String, Choice>) -> Result<String, String> {
        setup::write_settings(&self.home, choices).map_err(|error| error.to_string())?;
        match scheduler::start_background(&self.home, &self.program) {
            Ok(true) => Ok("The settings are saved and the scheduler is running.".to_owned()),
            Ok(false) => Ok(
                "The settings are saved. Stop the scheduler and start it again to use \
                them."
                    .to_owned(),
            ),
            Err(error) => Err(format!("The settings are saved, but {error}")),
        }
    }

    /// Sends `request` and returns the answer, or what went wrong.
    fn ask(&self, request: &Request) -> Result<Reply, String> {
        match ipc::call(&self.home, request) {
            Ok(Some(Reply::Error { message, .. })) => Err(message),
            Ok(Some(reply)) => Ok(reply),
            Ok(None) => Err("ettin is turned off, so nothing was changed.".to_owned()),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Returns a free ID made from `title`.
    fn free_id(&self, title: &str) -> Result<String, String> {
        let state = self.store.as_ref().map(Store::load).transpose();
        let runs = state
            .map_err(|error| error.to_string())?
            .unwrap_or_default()
            .runs;
        let taken = |id: &str| runs.keys().any(|known| known.eq_ignore_ascii_case(id));
        Ok(setup::free_id(title, taken))
    }

    /// Returns the text of the handoff that `wish` describes.
    fn write_handoff(&self, id: String, wish: &Wish) -> Result<String, String> {
        let project = self.home.project(&wish.project);
        let project = project.map_err(|error| error.to_string())?;
        toml::to_string(&wish.handoff(id, &project)).map_err(|error| error.to_string())
    }

    /// Submits what a person described. That person also approves it with this.
    fn add(&self, wish: &Wish, place: Arrangement) -> Result<Update, String> {
        let text = self.write_handoff(self.free_id(&wish.title)?, wish)?;
        let Reply::Submitted { run, .. } = self.ask(&Request::Add { text, place })? else {
            return Err("The scheduler gave an unexpected answer.".to_owned());
        };
        Ok(Update::Added(run.project, None))
    }

    /// Submits a complete handoff.
    fn add_text(&self, text: String) -> Result<Update, String> {
        let by = "you".to_owned();
        match self.ask(&Request::Submit { text, by })? {
            Reply::Submitted { run, .. } => Ok(Update::Added(run.project, None)),
            _ => Err("The scheduler gave an unexpected answer.".to_owned()),
        }
    }

    /// Registers the project in `folder` as `id`, and lets handoffs start there if they may.
    fn add_project(&self, id: String, folder: &Path, automatic: bool) -> Update {
        if let Err(error) = setup::add_project(&self.home, &id, folder) {
            return Update::Failure(error.to_string());
        }
        let project = id.clone();
        let allowed = if automatic {
            self.ask(&Request::SetAutomatic { project, automatic })
                .map(|_| ())
        } else {
            Ok(())
        };
        let text = match allowed {
            Ok(()) => {
                format!("{id} is ready. Add a first handoff, or ask Claude or Codex to write one.")
            }
            Err(problem) => {
                format!("{id} is ready, but its handoffs still ask before they start: {problem}")
            }
        };
        Update::Added(id, Some(text))
    }

    /// Adds the project and the handoffs for a first try.
    fn add_practice(&self) -> Result<Update, String> {
        setup::add_practice(&self.home).map_err(|error| error.to_string())?;
        let settings = self.home.settings().map_err(|error| error.to_string())?;
        let providers: Vec<String> = settings.providers.into_keys().collect();
        let ids = [
            self.free_id("practice-poem")?,
            self.free_id("practice-check")?,
        ];
        let id = |name: &str| ids[usize::from(name != "practice-poem")].clone();
        let wishes = setup::practice(&providers, id);
        let texts = wishes
            .into_iter()
            .map(|(id, wish)| self.write_handoff(id, &wish));
        let texts = texts.collect::<Result<_, _>>()?;
        let by = "ettin".to_owned();
        self.ask(&Request::SubmitAll { texts, by })?;
        Ok(Update::Added(setup::PRACTICE.to_owned(), None))
    }

    /// Carries out a command and reports how it went.
    fn carry_out(&mut self, command: Command) {
        let update = match command {
            Command::Watch(attempt) => {
                self.watched = attempt;
                return;
            }
            Command::FindAgents => {
                self.find_agents();
                return;
            }
            Command::SaveSettings(choices) => match self.save_settings(&choices) {
                Ok(text) => Update::Success(text),
                Err(text) => Update::Failure(text),
            },
            Command::AddProject {
                id,
                folder,
                automatic,
            } => self.add_project(id, &folder, automatic),
            Command::OpenFolder => {
                let opened = std::process::Command::new("explorer.exe")
                    .arg(self.home.path())
                    .spawn();
                match opened {
                    Ok(_) => return,
                    Err(error) => Update::Failure(error.to_string()),
                }
            }
            Command::Hidden(hidden) => {
                self.hidden = hidden;
                return;
            }
            Command::SavePreference(changed) => match self.save_preference(changed) {
                Ok(()) => return,
                Err(error) => Update::Failure(error.to_string()),
            },
            Command::StartWithWindows(wanted) => {
                let desktop = self.desktop.as_ref();
                match desktop.map(|desktop| desktop.start_with_windows(wanted)) {
                    Some(Err(error)) => Update::Failure(error.to_string()),
                    _ => return,
                }
            }
            Command::CheckForUpdate => {
                self.check_for_update();
                return;
            }
            Command::Change(requests) => {
                let sent = requests
                    .iter()
                    .try_for_each(|request| self.ask(request).map(|_| ()));
                // A problem shows up again in the next round.
                let _ = self.refresh_state();
                self.send(Update::Settled);
                sent.map_or_else(Update::Failure, |()| Update::Saved)
            }
            Command::Add(wish, place) => self.add(&wish, place).unwrap_or_else(Update::Failure),
            Command::AddText(text) => self.add_text(text).unwrap_or_else(Update::Failure),
            Command::Practice => self.add_practice().unwrap_or_else(Update::Failure),
            Command::StartScheduler => {
                match scheduler::start_background(&self.home, &self.program) {
                    Ok(_) => Update::Success("ettin is on.".to_owned()),
                    Err(error) => Update::Failure(error.to_string()),
                }
            }
            Command::Shutdown => match ipc::call(&self.home, &Request::Shutdown) {
                Ok(Some(Reply::Error { message, .. })) => Update::Failure(message),
                // Without a scheduler there is nothing left to end.
                Ok(_) => Update::Ended,
                Err(error) => Update::Failure(error.to_string()),
            },
            Command::Send(request) => match self.ask(&request) {
                Ok(Reply::Done { message }) => Update::Success(message),
                Ok(_) => return,
                Err(error) => Update::Failure(error),
            },
        };
        if matches!(update, Update::Added(..)) {
            // The window has to know a new project before it can open it. A problem shows up again
            // in the next round.
            let _ = self.refresh();
        }
        self.send(update);
    }
}
