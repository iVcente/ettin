//! The real programs: a scheduler process, clients that connect to it and a hard kill.

mod common;

use common::{Fixture, approve, find, handoff, task, wait_for};
use ettin::model::TaskStatus;
use std::fs;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Output};

/// Keeps test programs from opening windows.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Returns the `ettin` command for the home folder of `fixture`.
fn ettin(fixture: &Fixture, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ettin"));
    command
        .arg("--home")
        .arg(fixture.home.path())
        .args(args)
        .creation_flags(CREATE_NO_WINDOW);
    command
}

/// Runs a client command and returns its exit code and output.
fn client(fixture: &Fixture, args: &[&str]) -> (i32, String) {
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

/// A scheduler process that ends with the test.
struct Server(Child);

impl Server {
    /// Starts a scheduler and waits until it answers.
    fn start(fixture: &Fixture) -> Self {
        let server = Self(ettin(fixture, &["serve"]).spawn().unwrap());
        wait_for(|| client(fixture, &["pause", "nothing"]).0 != 6);
        server
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Checks the exit codes and that a repeated submission finds the same run.
#[test]
fn clients_talk_to_the_scheduler() {
    let fixture = Fixture::new();
    let file = fixture.path("alpha", "handoff.toml");
    fs::write(
        &file,
        handoff("night", "alpha", &task("a", "claude", "", "")),
    )
    .unwrap();
    let file = file.to_str().unwrap();
    assert_eq!(client(&fixture, &["submit", file]).0, 6);

    let mut server = Server::start(&fixture);
    let (code, text) = client(&fixture, &["--json", "submit", file, "--by", "codex"]);
    let reply: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        (code, &reply["created"], &reply["run"]["submitted_by"]),
        (0, &true.into(), &"codex".into())
    );
    let (code, text) = client(&fixture, &["submit", file]);
    assert!(code == 0 && text.starts_with("Already submitted"), "{text}");
    assert!(
        client(&fixture, &["show", "night"])
            .1
            .contains("waiting for approval")
    );
    assert!(
        client(&fixture, &["report", "night"])
            .1
            .contains("Not approved yet")
    );
    assert_eq!(client(&fixture, &["show", "other"]).0, 4);
    assert_eq!(client(&fixture, &["retry", "night", "a"]).0, 5);
    fs::write(file, "id = 'x'").unwrap();
    assert_eq!(client(&fixture, &["submit", file]).0, 3);
    // Approval is not a command.
    assert_eq!(client(&fixture, &["approve", "night"]).0, 2);

    assert_eq!(client(&fixture, &["drain"]).0, 0);
    assert!(server.0.wait().unwrap().success());
    // Reading still works, changing doesn't.
    assert!(client(&fixture, &["list"]).1.contains("unapproved"));
    assert_eq!(client(&fixture, &["pause", "night"]).0, 6);
}

/// Checks that a killed scheduler process leaves its worker running and the next one adopts it.
#[test]
fn killed_scheduler_loses_nothing() {
    let fixture = Fixture::new();
    let gate = fixture.path("alpha", "gate");
    let script = format!("[[attempt]]\nwait_for = '{}'", gate.display());
    let mut scheduler = fixture.open();
    fixture.start(
        &mut scheduler,
        "night",
        &(task("a", "claude", "write = ['code']", &script)
            + &task("b", "claude", "depends_on = ['a']", "")),
    );
    drop(scheduler);

    let server = Server::start(&fixture);
    let stream = ettin::host::stream_file(&fixture.home.attempt("night/a/1"));
    wait_for(|| stream.exists());
    drop(server);
    let mut server = Server::start(&fixture);
    // Drain has to let the current attempt finish and start nothing else.
    assert_eq!(client(&fixture, &["drain"]).0, 0);
    fs::write(gate, "").unwrap();
    assert!(server.0.wait().unwrap().success());

    let scheduler = fixture.open();
    assert_eq!(
        (
            find(&scheduler, "night", "a").status,
            find(&scheduler, "night", "a").attempts
        ),
        (TaskStatus::Done, 1)
    );
    assert_eq!(
        (
            find(&scheduler, "night", "b").status,
            find(&scheduler, "night", "b").attempts
        ),
        (TaskStatus::Pending, 0)
    );
}

/// Checks that an approval given while the scheduler was down is picked up by the process.
#[test]
fn approved_work_runs_in_the_background() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    common::submit(
        &mut scheduler,
        &handoff("night", "alpha", &task("a", "codex", "", "")),
    );
    approve(&mut scheduler, "night");
    drop(scheduler);
    let _server = Server::start(&fixture);
    wait_for(|| {
        client(&fixture, &["report", "night"])
            .1
            .contains("1 of 1 tasks done")
    });
}
