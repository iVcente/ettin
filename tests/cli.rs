//! The real programs: a scheduler process, clients that connect to it and a hard kill.

mod common;

use common::{Fixture, approve, client, ettin, find, handoff, task, wait_for};
use ettin::ipc::{self, ErrorCode, Reply, Request};
use ettin::model::TaskStatus;
use ettin::store::Store;
use std::fs;
use std::process::Child;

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
    // Approval is not a command, and sending the request by hand doesn't help either.
    assert_eq!(client(&fixture, &["approve", "night"]).0, 2);
    let digest = reply["run"]["digest"].as_str().unwrap().to_owned();
    let approval = Request::Approve {
        run: "night".to_owned(),
        digest,
        choices: Default::default(),
    };
    let answer = ipc::call(&fixture.home, &approval).unwrap().unwrap();
    assert!(matches!(
        answer,
        Reply::Error {
            code: ErrorCode::Forbidden,
            ..
        }
    ));
    assert!(
        client(&fixture, &["show", "night"])
            .1
            .contains("waiting for approval")
    );

    let automatic = Request::SetAutomatic {
        project: "alpha".to_owned(),
        automatic: true,
    };
    let answer = ipc::call(&fixture.home, &automatic).unwrap().unwrap();
    assert!(matches!(
        answer,
        Reply::Error {
            code: ErrorCode::Forbidden,
            ..
        }
    ));

    // A folder is a batch, and checking it adds nothing.
    let folder = fixture.path("alpha", "batch");
    fs::create_dir(&folder).unwrap();
    let step = task("a", "claude", "", "");
    let second = format!("after = ['one']\n{step}");
    fs::write(folder.join("1.toml"), handoff("two", "alpha", &second)).unwrap();
    fs::write(folder.join("2.toml"), handoff("one", "alpha", &step)).unwrap();
    let folder = folder.to_str().unwrap();
    let (code, text) = client(&fixture, &["check", folder]);
    assert!(
        code == 0 && text.contains("Nothing was submitted."),
        "{text}"
    );
    assert_eq!(client(&fixture, &["show", "one"]).0, 4);
    let (code, text) = client(&fixture, &["submit", folder]);
    assert!(
        code == 0 && text.find("New: one") < text.find("New: two"),
        "{text}"
    );

    assert_eq!(client(&fixture, &["drain"]).0, 0);
    assert!(server.0.wait().unwrap().success());
    // Reading still works, changing doesn't.
    assert!(client(&fixture, &["list"]).1.contains("needs approval"));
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
    let stream = ettin::host::stream_file(&fixture.attempt("night/a/1"));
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

/// Checks that the manual knows this installation and that its example is a valid handoff.
#[test]
fn manual_fits_the_installation() {
    let fixture = Fixture::new();
    let (code, text) = client(&fixture, &["guide"]);
    assert_eq!(code, 0);
    for part in [
        "### Project `beta`",
        "- Check `build`",
        "- Provider `codex`",
    ] {
        assert!(text.contains(part), "{part}");
    }
    let example = text.split("```toml").nth(1).unwrap();
    let example = example.split("```").next().unwrap();
    let handoff = ettin::handoff::parse(example.trim_start()).unwrap();
    assert_eq!(handoff.tasks.len(), 2);
    assert!(text.is_ascii());
}

/// Checks that a reader in another process sees every change, whoever opened the database first.
#[test]
fn readers_see_changes_of_another_process() {
    for reader_first in [true, false] {
        let fixture = Fixture::new();
        assert_eq!(client(&fixture, &["verify"]).0, 0);
        let open = || Store::open_read_only(&fixture.home.database()).unwrap();
        let early = reader_first.then(open);
        if let Some(reader) = &early {
            reader.stamp().unwrap();
            assert!(reader.load().unwrap().runs.is_empty());
        }
        let _server = Server::start(&fixture);
        let reader = early.unwrap_or_else(open);
        for run in ["one", "two"] {
            let before = reader.stamp().unwrap();
            let file = fixture.path("alpha", "handoff.toml");
            fs::write(&file, handoff(run, "alpha", &task("a", "claude", "", ""))).unwrap();
            assert_eq!(client(&fixture, &["submit", file.to_str().unwrap()]).0, 0);
            let news = reader.stamp().unwrap() != before;
            let seen = reader.load().unwrap().runs.contains_key(run);
            assert!(
                news && seen,
                "{run}, reader first: {reader_first}, {news}, {seen}"
            );
        }
    }
}
