//! The `ettin` command: the scheduler, its clients and the helpers that attempts call.

use clap::{Parser, Subcommand};
use ettin::config::Home;
use ettin::host::ATTEMPT_VARIABLE;
use ettin::ipc::{self, ErrorCode, Reply, Request};
use ettin::model::RunControl;
use ettin::process::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW};
use ettin::report::{self, RunView};
use ettin::store::Store;
use ettin::{evidence, host, scheduler};
use jiff::Timestamp;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

/// The request failed for a reason without its own code.
const EXIT_ERROR: u8 = 1;
/// The handoff or the request isn't valid. Code 2 already means a wrong command line.
const EXIT_REFUSED: u8 = 3;
/// The named run, task, attempt or provider doesn't exist.
const EXIT_NOT_FOUND: u8 = 4;
/// The request doesn't fit the current state.
const EXIT_CONFLICT: u8 = 5;
/// The request needs a running scheduler.
const EXIT_NOT_RUNNING: u8 = 6;
/// The check ran and failed.
const EXIT_CHECK_FAILED: u8 = 7;

/// Coordinate coding agents across local projects.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// The folder with settings and data. Defaults to Ettin in the local application data.
    #[arg(long, global = true, env = "ETTIN_HOME")]
    home: Option<PathBuf>,
    /// Print the reply as one line of JSON.
    #[arg(long, global = true)]
    json: bool,
    /// What to do.
    #[command(subcommand)]
    action: Action,
}

/// The subcommands.
#[derive(Debug, Subcommand)]
enum Action {
    /// Start the scheduler in the background.
    Start,
    /// Run the scheduler in this terminal.
    Serve,
    /// Submit a handoff. It waits until a person approves it in the dashboard.
    Submit {
        /// The handoff file, or - for standard input.
        file: PathBuf,
        /// Who submits it, for the record.
        #[arg(long, default_value = "cli")]
        by: String,
    },
    /// List all runs.
    List,
    /// Show the tasks of a run and what they wait for.
    Show {
        /// The run.
        run: String,
    },
    /// Print the report of a run.
    Report {
        /// The run.
        run: String,
    },
    /// Show one attempt.
    Attempt {
        /// The ID, such as run/task/1.
        id: String,
    },
    /// Start no new work of a run. Current attempts finish.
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
    /// Finish the current attempts, then end the scheduler.
    Drain,
    /// Run a check of the current task. Only works inside an attempt.
    Check {
        /// The name of the check.
        name: String,
    },
    /// Own one attempt. The scheduler calls this.
    #[command(hide = true)]
    Host {
        /// The folder of the attempt.
        folder: PathBuf,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

/// Carries out the command and returns the exit code.
fn run(cli: Cli) -> Result<u8, Box<dyn Error>> {
    // These two run inside an attempt and need no home folder.
    match &cli.action {
        Action::Host { folder } => return Ok(host::run(folder).map(|()| 0)?),
        Action::Check { name } => return check(name),
        _ => {}
    }
    let home = match cli.home {
        Some(path) => Home::new(path),
        None => Home::new(
            PathBuf::from(
                std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set, use --home")?,
            )
            .join("Ettin"),
        ),
    };
    let request = match cli.action {
        Action::Serve => return serve(home),
        Action::Start => return start(&home),
        Action::Submit { file, by } => Request::Submit {
            text: read_input(&file)?,
            by,
        },
        Action::List => Request::List,
        Action::Show { run } => Request::Show { run },
        Action::Report { run } => Request::Report { run },
        Action::Attempt { id } => Request::Attempt { id },
        Action::Pause { run } => Request::Pause { run },
        Action::Resume { run } => Request::Resume { run },
        Action::Retry { run, task } => Request::Retry { run, task },
        Action::ResumeProvider { provider } => Request::ResumeProvider { provider },
        Action::Drain => Request::Drain,
        Action::Host { .. } | Action::Check { .. } => unreachable!("handled above"),
    };
    let Some(reply) = ask(&home, &request)? else {
        eprintln!("error: the scheduler is not running, start it with 'ettin start'");
        return Ok(EXIT_NOT_RUNNING);
    };
    print_reply(&reply, cli.json)?;
    Ok(match reply {
        Reply::Error {
            code: ErrorCode::Refused,
            ..
        } => EXIT_REFUSED,
        Reply::Error {
            code: ErrorCode::NotFound,
            ..
        } => EXIT_NOT_FOUND,
        Reply::Error {
            code: ErrorCode::Conflict,
            ..
        } => EXIT_CONFLICT,
        _ => 0,
    })
}

/// Sends `request` to the scheduler, or answers it from the database if it only reads.
fn ask(home: &Home, request: &Request) -> Result<Option<Reply>, Box<dyn Error>> {
    if !home.database().exists() {
        return Ok(None);
    }
    if let Some(reply) = ipc::call(home, request)? {
        return Ok(Some(reply));
    }
    let state = Store::open_read_only(&home.database())?.load()?;
    Ok(report::answer(&state, request, Timestamp::now()))
}

/// Reads the handoff from `file` or from standard input.
fn read_input(file: &Path) -> io::Result<String> {
    if file.as_os_str() != "-" {
        return fs::read_to_string(file);
    }
    let mut text = String::new();
    io::stdin().read_to_string(&mut text)?;
    Ok(text)
}

/// Runs the scheduler in this process, with its log in the home folder.
fn serve(home: Home) -> Result<u8, Box<dyn Error>> {
    fs::create_dir_all(home.path())?;
    let log = File::options().create(true).append(true).open(home.log())?;
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(Mutex::new(log))
        .init();
    let result = scheduler::serve(home, std::env::current_exe()?);
    if let Err(error) = &result {
        tracing::error!(%error, "The scheduler stopped.");
    }
    Ok(result.map(|()| 0)?)
}

/// Starts the scheduler as a background process and waits until it answers.
fn start(home: &Home) -> Result<u8, Box<dyn Error>> {
    fs::create_dir_all(home.path())?;
    if ipc::call(home, &Request::List)?.is_some() {
        println!("The scheduler is already running.");
        return Ok(0);
    }
    // Terminals and agents can end everything they started, so the scheduler has to leave their job.
    let child = Command::new(std::env::current_exe()?)
        .arg("--home")
        .arg(home.path())
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            return Err(
                "this terminal doesn't let programs outlive it, run 'ettin serve' in another one"
                    .into(),
            );
        }
        Err(error) => return Err(error.into()),
    };
    for _ in 0..100 {
        thread::sleep(Duration::from_millis(100));
        if ipc::call(home, &Request::List)?.is_some() {
            println!("The scheduler is running, process {}.", child.id());
            return Ok(0);
        }
        if child.try_wait()?.is_some() {
            break;
        }
    }
    Err(format!("the scheduler did not start, see {}", home.log().display()).into())
}

/// Runs a check of the attempt that this process belongs to.
fn check(name: &str) -> Result<u8, Box<dyn Error>> {
    let folder = std::env::var_os(ATTEMPT_VARIABLE).ok_or("checks only run inside an attempt")?;
    let record = evidence::run_check(Path::new(&folder), name)?;
    let word = if record.success { "passed" } else { "failed" };
    println!("Check '{name}' {word}.");
    Ok(if record.success { 0 } else { EXIT_CHECK_FAILED })
}

/// Prints `reply` for a person, or as JSON. Errors for people go to the error output.
fn print_reply(reply: &Reply, json: bool) -> Result<(), Box<dyn Error>> {
    if json {
        println!("{}", serde_json::to_string(reply)?);
        return Ok(());
    }
    match reply {
        Reply::Submitted { created, run } => {
            let word = if *created {
                "Submitted"
            } else {
                "Already submitted"
            };
            println!("{word}: {} with {} tasks.", run.id, run.tasks.len());
            print_run(run);
        }
        Reply::Runs { runs } if runs.is_empty() => println!("There are no runs."),
        Reply::Runs { runs } => runs
            .iter()
            .for_each(|run| println!("{}  {}  {}", run.id, stage(run), run.title)),
        Reply::Run { run } => print_run(run),
        Reply::Report { text } => print!("{text}"),
        Reply::Attempt { attempt } => println!("{}", serde_json::to_string_pretty(attempt)?),
        Reply::Done { message } => println!("{message}"),
        Reply::Error { message, .. } => eprintln!("error: {message}"),
    }
    Ok(())
}

/// Returns one word for where `run` stands.
fn stage(run: &RunView) -> &'static str {
    match (run.approved_at, run.control) {
        (None, _) => "unapproved",
        (Some(_), RunControl::Paused) => "paused",
        (Some(_), RunControl::Active) => "approved",
    }
}

/// Prints the tasks of `run`.
fn print_run(run: &RunView) {
    println!("{} ({}, {})", run.title, run.project, stage(run));
    for task in &run.tasks {
        let news = task.waiting.as_ref().unwrap_or(&task.outcome);
        println!(
            "  {:<20} {:<10} {:<8} {news}",
            task.id,
            task.provider,
            task.status.to_string()
        );
    }
}
