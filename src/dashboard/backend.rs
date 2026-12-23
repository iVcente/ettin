//! The part of the dashboard that waits: for the database, the scheduler and files.
//!
//! It runs on its own thread, so the window never freezes. It only reads the database. Every change
//! is a request to the scheduler, like that of any other client.

use crate::config::Home;
use crate::evidence::{self, CheckRecord};
use crate::files;
use crate::host;
use crate::ipc::{self, Reply, Request};
use crate::model::State;
use crate::scheduler;
use crate::store::{Store, StoreError};
use std::io;
use std::path::PathBuf;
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

/// News for the window.
#[derive(Debug)]
pub enum Update {
    /// The database changed.
    State(Box<State>),
    /// The scheduler came, went or began to drain.
    Connection(Connection),
    /// The watched files changed.
    Files(AttemptFiles),
    /// A command was carried out.
    Success(String),
    /// Something failed.
    Failure(String),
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
    /// Starts the thread for `home`. The `program` is the ettin executable that can be started.
    ///
    /// `wake` is called after every update, so the window can draw it.
    pub fn start(home: Home, program: PathBuf, wake: impl Fn() + Send + 'static) -> Self {
        let (commands, receiver) = mpsc::channel();
        let (sender, updates) = mpsc::channel();
        let mut worker = Worker {
            home,
            program,
            store: None,
            stamp: None,
            connection: Connection::Unknown,
            watched: None,
            shown: AttemptFiles::default(),
            problem: None,
            updates: sender,
            wake: Box::new(wake),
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
    wake: Box<dyn Fn() + Send>,
}

impl Worker {
    /// Works until the window is gone.
    fn run(&mut self, commands: &Receiver<Command>) {
        loop {
            let result = self.refresh();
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
        self.refresh_state()?;
        self.refresh_files()?;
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
            self.stamp = Some(stamp);
            self.send(Update::State(Box::new(state)));
        }
        Ok(())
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

    /// Carries out a command and reports how it went.
    fn carry_out(&mut self, command: Command) {
        let update = match command {
            Command::Watch(attempt) => {
                self.watched = attempt;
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
