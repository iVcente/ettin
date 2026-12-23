//! A disposable installation for the simulations. No real agent, account or project is involved.

#![allow(dead_code, reason = "each test file uses a different part")]

use ettin::clock::Clock;
use ettin::config::Home;
use ettin::engine;
use ettin::ipc::{Reply, Request};
use ettin::model::{Attempt, Task, TaskStatus};
use ettin::scheduler::Scheduler;
use jiff::Timestamp;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// The longest real time that a simulation may take.
pub const PATIENCE: Duration = Duration::from_secs(30);

/// A home folder with two projects, `alpha` and `beta`, and the providers `claude` and `codex`.
///
/// Each project has the workspaces `code` and `docs` and a check called `build`. The check fails
/// while a file called `broken` exists in `code`.
pub struct Fixture {
    /// Deletes everything at the end.
    folder: TempDir,
    /// The home folder of the scheduler.
    pub home: Home,
    /// The clock that the simulation moves.
    pub clock: Clock,
}

impl Fixture {
    /// Creates the installation.
    pub fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::new(folder.path().join("home"));
        fs::create_dir_all(home.path()).unwrap();
        let agent = env!("CARGO_BIN_EXE_ettin-fake-agent");
        let provider =
            |name| format!("[providers.{name}]\nadapter = 'fake'\nprogram = '{agent}'\n");
        fs::write(
            home.path().join("config.toml"),
            provider("claude") + &provider("codex"),
        )
        .unwrap();
        let fixture = Self {
            folder,
            home,
            clock: Clock::manual("2026-12-24T01:00:00Z".parse().unwrap()),
        };
        for project in ["alpha", "beta"] {
            let (code, docs) = (fixture.path(project, "code"), fixture.path(project, "docs"));
            fs::create_dir_all(&code).unwrap();
            fs::create_dir_all(&docs).unwrap();
            let text = format!(
                "ignore = ['Binaries']\n[workspaces]\ncode = '{}'\ndocs = '{}'\n[checks.build]\n\
                program = 'cmd.exe'\nargs = ['/d', '/c', 'if exist broken exit 1']\nworkspace = 'code'\n",
                code.display(),
                docs.display()
            );
            let folder = fixture.home.path().join("projects").join(project);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("project.toml"), text).unwrap();
        }
        fixture
    }

    /// Returns a path inside a project folder.
    pub fn path(&self, project: &str, inner: &str) -> PathBuf {
        self.folder.path().join(project).join(inner)
    }

    /// Returns the folder of an attempt of the project `alpha`.
    pub fn attempt(&self, id: &str) -> PathBuf {
        self.home.attempt("alpha", id)
    }

    /// Makes a copy of the simulated agent called `name`, so its processes can be told apart.
    pub fn copy_agent(&self, name: &str) -> PathBuf {
        let program = self.folder.path().join(name);
        fs::copy(env!("CARGO_BIN_EXE_ettin-fake-agent"), &program).unwrap();
        program
    }

    /// Opens the scheduler, as a start or a restart would.
    pub fn open(&self) -> Scheduler {
        Scheduler::open(
            self.home.clone(),
            self.clock.clone(),
            env!("CARGO_BIN_EXE_ettin").into(),
        )
        .unwrap()
    }

    /// Submits and approves a handoff called `run` for the project `alpha`.
    pub fn start(&self, scheduler: &mut Scheduler, run: &str, tasks: &str) {
        submit(scheduler, &handoff(run, "alpha", tasks));
        approve(scheduler, run);
    }

    /// Lets the simulation run until nothing is active, without moving the clock.
    pub fn settle(&self, scheduler: &mut Scheduler) {
        wait_for(|| {
            scheduler.tick().unwrap();
            scheduler.state().open_attempts().next().is_none()
        });
    }

    /// Lets the simulation run to the end and skips all waiting times.
    pub fn finish(&self, scheduler: &mut Scheduler) {
        loop {
            self.settle(scheduler);
            match engine::next_wake(scheduler.state(), self.clock.now()) {
                Some(wake) => self.clock.advance_to(wake),
                None => return,
            }
        }
    }
}

/// Repeats `condition` until it is true, and fails the test if that takes too long.
pub fn wait_for(mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < PATIENCE, "the simulation is stuck");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Returns a handoff.
pub fn handoff(run: &str, project: &str, tasks: &str) -> String {
    format!("id = '{run}'\nproject = '{project}'\ntitle = 'Simulated night'\n{tasks}")
}

/// Returns a task with `fields` whose agent follows `script`.
pub fn task(id: &str, provider: &str, fields: &str, script: &str) -> String {
    format!(
        "\n[[task]]\nid = '{id}'\nprovider = '{provider}'\n{fields}\n\
        brief = '''\nDo {id}.\n```script\n{script}\n```\n'''\n"
    )
}

/// Submits `text` and fails the test if it is refused.
pub fn submit(scheduler: &mut Scheduler, text: &str) -> bool {
    match request(
        scheduler,
        Request::Submit {
            text: text.to_owned(),
            by: "test".to_owned(),
        },
    ) {
        Reply::Submitted { created, .. } => created,
        other => panic!("unexpected reply {other:?}"),
    }
}

/// Sends a request without a pipe.
pub fn request(scheduler: &mut Scheduler, request: Request) -> Reply {
    scheduler.handle(request).unwrap()
}

/// Approves a run the way the dashboard will.
pub fn approve(scheduler: &mut Scheduler, run: &str) {
    let digest = scheduler.state().runs[run].digest.clone();
    let approval = Request::Approve {
        run: run.to_owned(),
        digest,
        choices: Default::default(),
    };
    let reply = request(scheduler, approval);
    assert!(
        matches!(reply, Reply::Done { .. }),
        "unexpected reply {reply:?}"
    );
}

/// Returns a task of a run.
pub fn find<'a>(scheduler: &'a Scheduler, run: &str, task: &str) -> &'a Task {
    scheduler.state().runs[run].task(task).unwrap()
}

/// Returns the status and the number of attempts of a task.
pub fn progress(scheduler: &Scheduler, run: &str, task: &str) -> (TaskStatus, u32) {
    let task = find(scheduler, run, task);
    (task.status, task.attempts)
}

/// Returns the IDs of all attempts in the order they were reserved.
pub fn order(scheduler: &Scheduler) -> Vec<String> {
    let mut attempts: Vec<&Attempt> = scheduler.state().attempts.values().collect();
    attempts.sort_by_key(|attempt| (attempt.reserved_at, attempt.number));
    attempts.iter().map(|attempt| attempt.id()).collect()
}

/// Returns `text` as a time.
pub fn time(text: &str) -> Timestamp {
    text.parse().unwrap()
}

/// Keeps test programs from opening windows.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Returns the `ettin` command for the home folder of `fixture`.
pub fn ettin(fixture: &Fixture, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ettin"));
    command
        .arg("--home")
        .arg(fixture.home.path())
        .args(args)
        .creation_flags(CREATE_NO_WINDOW);
    command
}

/// Runs a client command and returns its exit code and output.
pub fn client(fixture: &Fixture, args: &[&str]) -> (i32, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = ettin(fixture, args).output().unwrap();
    (
        status.code().unwrap(),
        String::from_utf8(stdout).unwrap() + &String::from_utf8(stderr).unwrap(),
    )
}
