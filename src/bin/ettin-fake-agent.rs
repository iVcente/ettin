//! A simulated agent for the tests.
//!
//! It follows a script inside its prompt instead of calling a model. The script is a TOML block
//! between "```script" and "```", with one `[[attempt]]` per attempt. The last one repeats.
//!
//! Started with the arguments of a real agent, it answers in the format of that agent. Started with
//! `linger <file>`, it only waits for that file, like a program that someone left open. Started with
//! `start-service <copy>`, it starts a copy of itself that does so, the way Unreal starts its server.
//! It can also stand in for a new version of ettin.

use ettin::adapter::FakeEvent;
use ettin::files;
use ettin::host::{self, ATTEMPT_VARIABLE, Launch, PROGRAM_VARIABLE};
use ettin::model::{Acceptance, ClaimedStatus, FailureKind, Finding, WorkerResult};
use ettin::process::{self, CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use std::error::Error;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The variable that gives the simulated Codex account credits.
const CREDITS_VARIABLE: &str = "ETTIN_FAKE_CREDITS";

/// The version that this program claims when a test installs it as an update.
const NEW_VERSION: &str = "99.0.0";

/// The output format of an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialect {
    /// The own format of the simulated agent.
    Own,
    /// The format of Claude Code.
    Claude,
    /// The format of Codex.
    Codex,
}

/// The whole script.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Script {
    /// What to do in each attempt.
    attempt: Vec<Step>,
}

/// What to do in one attempt. The fields are carried out in this order.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Step {
    /// Files to write, relative to the working folder.
    edit: Vec<PathBuf>,
    /// Checks to run.
    check: Vec<String>,
    /// Files to write after the checks.
    edit_after: Vec<PathBuf>,
    /// A file to wait for, so a test can decide when the agent goes on.
    wait_for: Option<PathBuf>,
    /// How many seconds to work.
    seconds: u64,
    /// Report paid overage, then go on.
    overage: bool,
    /// End at the usage limit.
    limit: bool,
    /// When the usage limit or the overage resets.
    resets_at: Option<Timestamp>,
    /// End with a rejected sign-in.
    signed_out: bool,
    /// End with a temporary service error.
    unavailable: bool,
    /// End without a result, with this exit code.
    crash: Option<i32>,
    /// The status to claim.
    status: Option<ClaimedStatus>,
    /// The failure to report.
    failure: FailureKind,
    /// Leave the criteria unmet.
    unmet: bool,
    /// Findings to report.
    findings: Vec<Finding>,
    /// The summary to report.
    summary: Option<String>,
    /// What to say on the way.
    say: Vec<String>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let dialect = match std::env::args().nth(1).as_deref() {
        Some("auth") => {
            println!(r#"{{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty"}}"#);
            return Ok(());
        }
        Some("app-server") => return serve_account(),
        Some("linger") => {
            let stop = std::env::args_os().nth(2).ok_or("no file to wait for")?;
            wait_for(Path::new(&stop));
            return Ok(());
        }
        Some("start-service") => {
            let service = std::env::args_os().nth(2).ok_or("no service to start")?;
            return Ok(start_service(Path::new(&service))?);
        }
        Some("--version") => {
            println!("ettin {NEW_VERSION}");
            return Ok(());
        }
        Some("--home") => return pretend_installed(),
        Some("/VERYSILENT") => return pretend_installer(),
        Some("--print") => Dialect::Claude,
        Some("exec") => Dialect::Codex,
        _ => Dialect::Own,
    };
    // Codex locks its tool servers in like this. Nothing may depend on leaving the job of an agent.
    process::contain_children(false)?;
    let folder = PathBuf::from(std::env::var_os(ATTEMPT_VARIABLE).ok_or("not inside an attempt")?);
    let launch: Launch = files::read_json(&host::launch_file(&folder))?.ok_or("no launch file")?;
    let mut prompt = String::new();
    std::io::stdin().read_to_string(&mut prompt)?;
    let script = prompt
        .split("```script")
        .nth(1)
        .and_then(|rest| rest.split("```").next());
    let script: Script = toml::from_str(script.unwrap_or_default())?;
    let index = usize::try_from(launch.number)?.min(script.attempt.len());
    let step = index
        .checked_sub(1)
        .map(|index| script.attempt[index].clone())
        .unwrap_or_default();
    act(&step)?;
    if let Some(event) = early_end(&step) {
        print_event(&event)?;
        std::process::exit(1);
    }
    if let Some(code) = step.crash {
        std::process::exit(code);
    }
    let task = launch
        .attempt
        .split('/')
        .nth(1)
        .ok_or("the attempt has no task")?
        .to_owned();
    let criteria = criteria(&prompt);
    print_result(dialect, result(&step, &task, &criteria))
}

/// Behaves like a new version of ettin or its dashboard, for the tests of the updates.
///
/// The files `broken-program` and `broken-window` in the home folder make it fail.
fn pretend_installed() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<_> = std::env::args_os().skip(2).collect();
    let home = PathBuf::from(arguments.first().ok_or("no home folder")?);
    if home.join("broken-program").exists() {
        std::fs::write(home.join("ettin.db"), "damaged")?;
        return Err("it is broken on purpose".into());
    }
    match arguments.get(2) {
        Some(sign) if !home.join("broken-window").exists() => Ok(std::fs::write(sign, "")?),
        Some(_) => Err("the window is broken on purpose".into()),
        None => Ok(()),
    }
}

/// Behaves like the installer of a new version that an update asks for the programs.
fn pretend_installer() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args();
    let folder = arguments.find_map(|text| text.strip_prefix("/UNPACK=").map(PathBuf::from));
    let folder = folder.ok_or("no folder")?;
    for name in ["ettin.exe", "ettin-ui.exe"] {
        std::fs::copy(std::env::current_exe()?, folder.join(name))?;
    }
    Err("nothing was installed".into())
}

/// Answers questions about the simulated Codex account until the input closes.
fn serve_account() -> Result<(), Box<dyn Error>> {
    let credits = std::env::var_os(CREDITS_VARIABLE).is_some();
    for line in std::io::stdin().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let result = match request["method"].as_str() {
            Some("account/read") => json!({"account": {"type": "chatgpt", "planType": "plus"}}),
            Some("account/rateLimits/read") => json!({"rateLimits": {
                "primary": {"usedPercent": 1},
                "credits": {"hasCredits": credits, "unlimited": false},
            }}),
            _ => json!({}),
        };
        if let Some(id) = request.get("id") {
            println!("{}", json!({"id": id, "result": result}));
        }
    }
    Ok(())
}

/// Prints `result` the way the agent of this dialect does.
fn print_result(dialect: Dialect, result: WorkerResult) -> Result<(), Box<dyn Error>> {
    match dialect {
        Dialect::Own => print_event(&FakeEvent::Result {
            result: Box::new(result),
        })?,
        Dialect::Claude => println!(
            "{}",
            json!({"type": "result", "is_error": false, "structured_output": result})
        ),
        Dialect::Codex => {
            let text = serde_json::to_string(&result)?;
            let item = json!({"id": "item_1", "type": "agent_message", "text": text});
            println!("{}", json!({"type": "item.completed", "item": item}));
            println!("{}", json!({"type": "turn.completed", "usage": {}}));
        }
    }
    Ok(())
}

/// Edits files, runs checks and waits, as `step` says.
fn act(step: &Step) -> Result<(), Box<dyn Error>> {
    for text in &step.say {
        print_event(&FakeEvent::Message { text: text.clone() })?;
    }
    write_files(&step.edit)?;
    let program = std::env::var_os(PROGRAM_VARIABLE).ok_or("no program to call checks with")?;
    let folder = PathBuf::from(std::env::var_os(ATTEMPT_VARIABLE).ok_or("not inside an attempt")?);
    for name in &step.check {
        run_check(Path::new(&program), &folder, name)?;
    }
    write_files(&step.edit_after)?;
    std::thread::sleep(Duration::from_secs(step.seconds));
    if step.overage {
        print_event(&FakeEvent::Overage {
            resets_at: step.resets_at,
        })?;
    }
    if let Some(path) = &step.wait_for {
        wait_for(path);
    }
    Ok(())
}

/// Starts `service`, a copy of this program, so that it leaves the job it is started in.
fn start_service(service: &Path) -> std::io::Result<()> {
    Command::new(service)
        .arg("linger")
        .arg(service.with_extension("stop"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
        .map(drop)
}

/// Waits until `path` exists, but not forever, so a failed test leaves nothing running.
fn wait_for(path: &Path) {
    let started = Instant::now();
    while !path.exists() && started.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Runs the check called `name` through the tool server, like a real agent.
fn run_check(program: &Path, folder: &Path, name: &str) -> Result<(), Box<dyn Error>> {
    let mut server = Command::new(program)
        .arg("tools")
        .arg(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let call = json!({"name": "run_check", "arguments": {"name": name}});
    let mut input = server.stdin.take().ok_or("the tool server has no input")?;
    for message in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": call}),
    ] {
        writeln!(input, "{message}")?;
    }
    drop(input);
    let output = server.wait_with_output()?;
    let answers = String::from_utf8(output.stdout)?;
    let answered = answers.lines().any(|line| line.contains("The check '"));
    if answered {
        Ok(())
    } else {
        Err(format!("the tool server gave no outcome: {answers}").into())
    }
}

/// Writes each file with content that differs every time.
fn write_files(paths: &[PathBuf]) -> std::io::Result<()> {
    paths.iter().try_for_each(|path: &PathBuf| write_file(path))
}

/// Writes one file.
fn write_file(path: &Path) -> std::io::Result<()> {
    std::fs::write(path, Timestamp::now().to_string())
}

/// Returns the event of a session that ends early, if `step` asks for one.
fn early_end(step: &Step) -> Option<FakeEvent> {
    if step.limit {
        Some(FakeEvent::Limit {
            resets_at: step.resets_at,
        })
    } else if step.signed_out {
        Some(FakeEvent::SignedOut)
    } else if step.unavailable {
        Some(FakeEvent::Unavailable)
    } else {
        None
    }
}

/// Returns the acceptance criteria listed in `prompt`.
fn criteria(prompt: &str) -> Vec<String> {
    let section = prompt
        .split("# Acceptance criteria\n")
        .nth(1)
        .unwrap_or_default();
    let lines = section.lines().take_while(|line| !line.starts_with('#'));
    lines
        .filter_map(|line| line.strip_prefix("- "))
        .map(str::to_owned)
        .collect()
}

/// Returns the result that `step` describes.
fn result(step: &Step, task: &str, criteria: &[String]) -> WorkerResult {
    let answer = |id: &String| Acceptance {
        id: id.clone(),
        met: !step.unmet,
        evidence: "simulated".to_owned(),
    };
    WorkerResult {
        status: step.status.unwrap_or(ClaimedStatus::Done),
        failure: step.failure,
        summary: step
            .summary
            .clone()
            .unwrap_or_else(|| format!("Simulated {task}.")),
        acceptance: criteria.iter().map(answer).collect(),
        findings: step.findings.clone(),
        decisions_needed: Vec::new(),
        carry_forward: vec![format!("fact from {task}")],
    }
}

/// Prints one event as a line.
fn print_event(event: &FakeEvent) -> Result<(), Box<dyn Error>> {
    println!("{}", serde_json::to_string(event)?);
    Ok(())
}
