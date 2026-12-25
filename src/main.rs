//! The `ettin` command: the scheduler, its clients and the helpers that attempts call.

use clap::{Parser, Subcommand};
use ettin::clock::Clock;
use ettin::config::Home;
use ettin::ipc::{self, ErrorCode, Reply, Request};
use ettin::model::State;
use ettin::report::{self, RunView};
use ettin::scheduler::Scheduler;
use ettin::store::Store;
use ettin::update;
use ettin::{guide, host, scheduler, tools};
use jiff::Timestamp;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;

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
/// Only the dashboard may ask for this.
const EXIT_FORBIDDEN: u8 = 7;

/// Coordinate coding agents across local projects.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// The folder with settings and data. Defaults to ettin in the local application data.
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
    /// Print the manual for agents that prepare work, with the projects of this computer.
    Guide,
    /// Submit handoffs, all or none. The project decides whether they wait for an approval.
    Submit {
        /// Handoff files, folders with handoff files, or - for standard input.
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Who submits it, for the record.
        #[arg(long, default_value = "cli")]
        by: String,
    },
    /// Find mistakes in handoffs without submitting them.
    Check {
        /// Handoff files, folders with handoff files, or - for standard input.
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Tell whether the scheduler is running.
    Status,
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
        /// Let everything behind it in its row on the timeline wait too.
        #[arg(long)]
        row: bool,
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
        /// What the agent should know, such as the decision it asked for.
        #[arg(long)]
        answer: Option<String>,
    },
    /// End a run for good. Agents that work on it are stopped.
    Cancel {
        /// The run.
        run: String,
    },
    /// Use a halted or paused provider again.
    ResumeProvider {
        /// The provider.
        provider: String,
    },
    /// Finish the current attempts, then end the scheduler.
    Drain,
    /// Offer the checks of a task to its agent. The agent program calls this.
    #[command(hide = true)]
    Tools {
        /// The folder of the attempt.
        folder: PathBuf,
    },
    /// Open everything without starting any work. An update calls this to try the new version.
    #[command(hide = true)]
    Verify,
    /// End the scheduler if no agent is running. The installer calls this before it changes files.
    #[command(hide = true)]
    MakeWay,
    /// Undo every change outside of the home folder. The uninstaller calls this.
    #[command(hide = true)]
    Retire,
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
        Action::Tools { folder } => {
            let (input, output) = (std::io::stdin().lock(), std::io::stdout().lock());
            return Ok(tools::serve(folder, input, output).map(|()| 0)?);
        }
        _ => {}
    }
    let usual = || Home::usual().ok_or("LOCALAPPDATA is not set, use --home");
    let home = cli.home.map(Home::new).map_or_else(usual, Ok)?;
    let request = match cli.action {
        Action::Serve => return serve(home),
        Action::MakeWay => return Ok(update::make_way(&home).map(|()| 0)?),
        Action::Retire => return Ok(update::retire(&home).map(|()| 0)?),
        Action::Verify => {
            Scheduler::open(home, Clock::System, std::env::current_exe()?)?;
            return Ok(0);
        }
        Action::Start => return start(&home),
        Action::Guide => return guide(&home),
        Action::Submit { files, by } => {
            let mut texts = read_input(&files)?;
            if texts.len() == 1 {
                let text = texts.remove(0);
                Request::Submit { text, by }
            } else {
                Request::SubmitAll { texts, by }
            }
        }
        Action::Check { files } => Request::Check {
            texts: read_input(&files)?,
        },
        Action::Status => Request::Status,
        Action::List => Request::List,
        Action::Show { run } => Request::Show { run },
        Action::Report { run } => Request::Report { run },
        Action::Attempt { id } => Request::Attempt { id },
        Action::Pause { run, row } => Request::Pause { run, row },
        Action::Resume { run } => Request::Resume { run },
        Action::Retry { run, task, answer } => Request::Retry { run, task, answer },
        Action::Cancel { run } => Request::Cancel { run },
        Action::ResumeProvider { provider } => Request::ResumeProvider { provider },
        Action::Drain => Request::Drain,
        Action::Host { .. } | Action::Tools { .. } => unreachable!("handled above"),
    };
    let only_check = matches!(request, Request::Check { .. });
    let Some(reply) = ask(&home, &request)? else {
        eprintln!("error: the scheduler is not running, start it with 'ettin start'");
        return Ok(EXIT_NOT_RUNNING);
    };
    match &reply {
        Reply::Batch { runs, .. } if only_check && !cli.json => {
            for run in runs {
                println!("Fine: {} with {} tasks.", run.id, run.tasks.len());
            }
            println!("No mistakes found. Nothing was submitted.");
        }
        _ => print_reply(&reply, cli.json)?,
    }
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
        Reply::Error {
            code: ErrorCode::Forbidden,
            ..
        } => EXIT_FORBIDDEN,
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

/// Reads the handoffs from `paths`. A folder stands for the TOML files in it, sorted by name.
fn read_input(paths: &[PathBuf]) -> io::Result<Vec<String>> {
    let explain = |path: &Path, error: io::Error| {
        io::Error::new(error.kind(), format!("{}: {error}", path.display()))
    };
    let mut texts = Vec::new();
    for path in paths {
        if path.as_os_str() == "-" {
            let mut text = String::new();
            io::stdin().read_to_string(&mut text)?;
            texts.push(text);
            continue;
        }
        let mut files = vec![path.clone()];
        if path.is_dir() {
            let entries = fs::read_dir(path)?.collect::<Result<Vec<_>, _>>()?;
            files = entries.into_iter().map(|entry| entry.path()).collect();
            files.retain(|file| file.extension().is_some_and(|kind| kind == "toml"));
            files.sort();
            if files.is_empty() {
                let empty = io::Error::other("there are no .toml files in this folder");
                return Err(explain(path, empty));
            }
        }
        for file in files {
            texts.push(fs::read_to_string(&file).map_err(|error| explain(&file, error))?);
        }
    }
    Ok(texts)
}

/// Prints the manual for agents.
fn guide(home: &Home) -> Result<u8, Box<dyn Error>> {
    let state = if home.database().exists() {
        Store::open_read_only(&home.database())?.load()?
    } else {
        State::default()
    };
    let program = std::env::current_exe()?;
    print!(
        "{}",
        guide::render(home, &state, &program.display().to_string())
    );
    Ok(0)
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

/// Starts the scheduler as a background process.
fn start(home: &Home) -> Result<u8, Box<dyn Error>> {
    let started = scheduler::start_background(home, &std::env::current_exe()?)?;
    let word = if started {
        "running"
    } else {
        "already running"
    };
    println!("The scheduler is {word}.");
    Ok(0)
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
        Reply::Batch { created, runs } => {
            for run in runs {
                let word = if created.contains(&run.id) {
                    "New"
                } else {
                    "Already submitted"
                };
                println!("{word}: {}", run.id);
                print_run(run);
            }
        }
        Reply::Runs { runs } if runs.is_empty() => println!("There are no runs."),
        Reply::Runs { runs } => runs
            .iter()
            .for_each(|run| println!("{}  {}  {}", run.id, run.stage, run.title)),
        Reply::Run { run } => print_run(run),
        Reply::Report { text } => print!("{text}"),
        Reply::Attempt { attempt } => println!("{}", serde_json::to_string_pretty(attempt)?),
        Reply::Done { message } => println!("{message}"),
        Reply::Status { pid, .. } => println!("The scheduler is running, process {pid}."),
        Reply::Error { message, .. } => eprintln!("error: {message}"),
    }
    Ok(())
}

/// Prints the tasks of `run`.
fn print_run(run: &RunView) {
    println!("{} ({}, {})", run.title, run.project, run.stage);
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
