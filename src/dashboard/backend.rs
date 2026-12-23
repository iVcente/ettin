//! The part of the dashboard that waits: for the database, the scheduler and files.
//!
//! It runs on its own thread, so the window never freezes. It only reads the database. Every change
//! to a run is a request to the scheduler, like that of any other client.

use crate::config::{Home, Preferences};
use crate::desktop::Desktop;
use crate::evidence::{self, CheckRecord};
use crate::files;
use crate::host;
use crate::ipc::{self, Reply, Request};
use crate::model::State;
use crate::scheduler;
use crate::setup::{self, Agent, Choice, Search};
use crate::store::{Store, StoreError};
use crate::update::{Installation, Package, UpdateError, Version};
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

/// How often the database and the scheduler are looked at.
const REFRESH_INTERVAL: Duration = Duration::from_millis(500);

/// The most output that is shown of an attempt.
const OUTPUT_LIMIT: u64 = 32 * 1024;

/// What the window can ask for.
#[derive(Debug)]
pub enum Command {
    /// Send a request to the scheduler.
    Send(Request),
    /// Start the scheduler in the background.
    StartScheduler,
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
    },
    /// Open the folder with everything about the installation.
    OpenFolder,
    /// Look for a new version and install it.
    CheckForUpdate,
    /// Save what a person chose in the settings.
    SavePreferences(Preferences),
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
    /// The end of its output, without secrets.
    pub output: String,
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
    /// The search for agents ended.
    Agents(Vec<Agent>),
    /// The update got further.
    Stage(UpdateStage),
    /// The watched files changed.
    Files(AttemptFiles),
    /// A command was carried out.
    Success(String),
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
            restart: false,
            busy: false,
            store: None,
            stamp: None,
            connection: Connection::Unknown,
            watched: None,
            shown: AttemptFiles::default(),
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
    /// Whether the scheduler was stopped for an update and has to be started again.
    restart: bool,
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
        self.refresh_state()?;
        self.refresh_files()?;
        self.refresh_options()?;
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
        let options = Options {
            preferences: self.home.preferences()?,
            starts_with_windows: self.desktop.as_ref().map(Desktop::starts_with_windows),
            projects: self.home.projects(),
        };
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

    /// Saves the `preferences` and applies those that concern other programs.
    fn save_preferences(&mut self, preferences: &Preferences) -> io::Result<()> {
        let text = toml::to_string(preferences).map_err(io::Error::other)?;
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
            self.store = Some(Store::open_read_only(&self.home.database())?);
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
            Connection::Running => match ipc::call(&self.home, &Request::Drain) {
                Ok(_) => self.restart = true,
                Err(error) => self.send(Update::Failure(error.to_string())),
            },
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
        if std::mem::take(&mut self.restart)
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
        let mut output = files::tail(&host::stream_file(&folder), OUTPUT_LIMIT)?;
        let errors = files::tail(&host::stderr_file(&folder), OUTPUT_LIMIT)?;
        if !errors.is_empty() {
            output = format!("{output}\n--- error output ---\n{errors}");
        }
        let current = AttemptFiles {
            attempt: watched.attempt.clone(),
            checks: evidence::records(&folder)?,
            output,
        };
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
            Command::AddProject { id, folder } => {
                match setup::add_project(&self.home, &id, &folder) {
                    Ok(file) => Update::Success(format!(
                        "Handoffs can use the project '{id}' now. Add its checks to {}.",
                        file.display()
                    )),
                    Err(error) => Update::Failure(error.to_string()),
                }
            }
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
            Command::SavePreferences(preferences) => match self.save_preferences(&preferences) {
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
            Command::StartScheduler => {
                match scheduler::start_background(&self.home, &self.program) {
                    Ok(_) => Update::Success("The scheduler is running.".to_owned()),
                    Err(error) => Update::Failure(error.to_string()),
                }
            }
            Command::Send(request) => match ipc::call(&self.home, &request) {
                Ok(Some(Reply::Error { message, .. })) => Update::Failure(message),
                Ok(Some(Reply::Done { message })) => Update::Success(message),
                Ok(Some(_)) => return,
                Ok(None) => Update::Failure("The scheduler is not running.".to_owned()),
                Err(error) => Update::Failure(error.to_string()),
            },
        };
        self.send(update);
    }
}
