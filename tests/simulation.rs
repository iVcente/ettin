//! Whole nights with simulated agents: real processes and files, but a clock that jumps ahead.
//!
//! The generic scenarios of the PowerShell coordinator are all here. Its cutover scenarios belong to
//! one project and stay with it.

mod common;

use common::{
    Fixture, approve, find, handoff, order, progress, request, submit, task, time, wait_for,
};
use ettin::claim::{self, Claim};
use ettin::engine::{self, Arrangement, Wait};
use ettin::host;
use ettin::ipc::{ErrorCode, Reply, Request};
use ettin::model::{Machine, ModelChoice, Phase, TaskStatus};
use ettin::process;
use ettin::scheduler::{Scheduler, SchedulerError};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

/// Checks that tasks run in dependency order and pass their facts on.
#[test]
fn dependencies_run_in_order() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let tasks = task(
        "review",
        "codex",
        "depends_on = ['build']\nread = ['code']",
        "",
    ) + &task(
        "build",
        "claude",
        "depends_on = ['audit']\nwrite = ['code']\nchecks = ['build']\ncriteria = ['works']",
        "[[attempt]]\nedit = ['a.txt']\ncheck = ['build']",
    ) + &task("audit", "claude", "read = ['code']", "");
    fixture.start(&mut scheduler, "night", &tasks);
    fixture.finish(&mut scheduler);
    for id in ["audit", "build", "review"] {
        assert_eq!(
            progress(&scheduler, "night", id),
            (TaskStatus::Done, 1),
            "{id}: {}",
            find(&scheduler, "night", id).outcome
        );
    }
    let prompt = fs::read_to_string(host::prompt_file(&fixture.attempt("night/review/1"))).unwrap();
    assert!(prompt.contains("fact from build") && !prompt.contains("fact from audit"));
}

/// Checks that nothing starts without approval, and that a repeated handoff stays one run.
#[test]
fn submission_never_starts_work() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let text = handoff("night", "alpha", &task("a", "claude", "", ""));
    assert!(submit(&mut scheduler, &text));
    assert!(!submit(&mut scheduler, &text));
    fixture.finish(&mut scheduler);
    assert_eq!(scheduler.state().runs.len(), 1);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Pending, 0));

    // The same ID with another plan must not slip under an earlier approval.
    let other = Request::Submit {
        text: text.replace("Do a.", "Do more."),
        by: "test".to_owned(),
    };
    assert!(matches!(
        request(&mut scheduler, other),
        Reply::Error {
            code: ErrorCode::Conflict,
            ..
        }
    ));
    let outdated = Request::Approve {
        run: "night".to_owned(),
        digest: "another digest".to_owned(),
        choices: Default::default(),
    };
    assert!(matches!(
        request(&mut scheduler, outdated),
        Reply::Error {
            code: ErrorCode::Conflict,
            ..
        }
    ));
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Pending, 0));

    approve(&mut scheduler, "night");
    fixture.finish(&mut scheduler);
    assert!(!submit(&mut scheduler, &text));
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 1));
}

/// Checks that both providers work at the same time, each on its own project.
#[test]
fn projects_run_side_by_side() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let gate = fixture.path("alpha", "gate");
    let script = format!("[[attempt]]\nwait_for = '{}'", gate.display());
    submit(
        &mut scheduler,
        &handoff(
            "one",
            "alpha",
            &task("a", "claude", "write = ['code']", &script),
        ),
    );
    submit(
        &mut scheduler,
        &handoff(
            "two",
            "beta",
            &task("b", "codex", "write = ['code']", &script),
        ),
    );
    approve(&mut scheduler, "one");
    approve(&mut scheduler, "two");
    wait_for(|| {
        scheduler.tick().unwrap();
        scheduler
            .state()
            .open_attempts()
            .filter(|attempt| matches!(attempt.phase, Phase::Running { .. }))
            .count()
            == 2
    });
    fs::write(gate, "").unwrap();
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "one", "a"), (TaskStatus::Done, 1));
    assert_eq!(progress(&scheduler, "two", "b"), (TaskStatus::Done, 1));
}

/// Checks that heavy work of different projects and providers takes turns.
#[test]
fn heavy_work_takes_turns() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    submit(
        &mut scheduler,
        &handoff(
            "one",
            "alpha",
            &task("a", "claude", "write = ['code']\nmachine = 'heavy'", ""),
        ),
    );
    submit(
        &mut scheduler,
        &handoff(
            "two",
            "beta",
            &task("b", "codex", "write = ['code']\nmachine = 'heavy'", ""),
        ),
    );
    approve(&mut scheduler, "one");
    approve(&mut scheduler, "two");
    assert_eq!(scheduler.reserve().unwrap(), ["one/a/1"]);
    let Reply::Run { run } = request(
        &mut scheduler,
        Request::Show {
            run: "two".to_owned(),
        },
    ) else {
        panic!()
    };
    assert_eq!(
        run.tasks[0].waiting.as_deref(),
        Some("the machine is held by one/a/1")
    );
    scheduler.launch("one/a/1").unwrap();
    wait_for(|| {
        scheduler.tick().unwrap();
        let heavy = scheduler
            .state()
            .open_attempts()
            .filter(|attempt| attempt.machine == Machine::Heavy);
        assert!(heavy.count() <= 1);
        progress(&scheduler, "two", "b").0 == TaskStatus::Done
    });
    assert_eq!(progress(&scheduler, "one", "a"), (TaskStatus::Done, 1));
}

/// Checks that heavy work waits for a program that someone has open, and light work doesn't.
#[test]
fn heavy_work_waits_for_open_programs() {
    let fixture = Fixture::new();
    let editor = fixture.copy_agent(&format!("ettin-editor-{}.exe", std::process::id()));
    let config = fixture.home.path().join("config.toml");
    // The case differs on purpose.
    let machine = format!(
        "\n[machine]\nheavy_programs = ['Ettin-Editor-{}.EXE']\n",
        std::process::id()
    );
    fs::write(&config, fs::read_to_string(&config).unwrap() + &machine).unwrap();
    let stop = editor.with_extension("stop");
    let mut open = Command::new(&editor)
        .arg("linger")
        .arg(&stop)
        .spawn()
        .unwrap();

    let mut scheduler = fixture.open();
    let tasks = task("build", "claude", "machine = 'heavy'", "")
        + &task("measure", "claude", "machine = 'quiet'", "")
        + &task("read", "codex", "read = ['code']", "");
    fixture.start(&mut scheduler, "night", &tasks);
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "read"), (TaskStatus::Done, 1));
    // The reason has to survive in the database, because clients read it there.
    drop(scheduler);
    let mut scheduler = fixture.open();
    let state = scheduler.state();
    for id in ["build", "measure"] {
        let task = find(&scheduler, "night", id);
        let reason = engine::waiting_reason(state, &state.runs["night"], task, fixture.clock.now());
        let program = format!(
            "ettin-editor-{}.exe (process {})",
            std::process::id(),
            open.id()
        );
        assert_eq!(reason, Some(Wait::OutsideProgram(program)));
        assert_eq!(task.attempts, 0);
    }

    fs::write(&stop, "").unwrap();
    open.wait().unwrap();
    fixture.finish(&mut scheduler);
    for id in ["build", "measure"] {
        assert_eq!(progress(&scheduler, "night", id), (TaskStatus::Done, 1));
    }
    assert_eq!(scheduler.state().outside_program, None);
}

/// Checks that a shared service that leaves the job on purpose outlives the attempt.
#[test]
fn shared_services_survive() {
    let fixture = Fixture::new();
    let names = [format!("ettin-service-{}.exe", std::process::id())];
    let service = fixture.copy_agent(&names[0]);
    let project = fixture.home.path().join("projects/alpha/project.toml");
    let check = format!(
        "\n[checks.serve]\nprogram = '{}'\nargs = ['start-service', '{}']\nworkspace = 'code'\n",
        env!("CARGO_BIN_EXE_ettin-fake-agent"),
        service.display()
    );
    fs::write(&project, fs::read_to_string(&project).unwrap() + &check).unwrap();
    let mut scheduler = fixture.open();
    let fields = "read = ['code']\nchecks = ['serve']";
    let script = "[[attempt]]\ncheck = ['serve']";
    fixture.start(
        &mut scheduler,
        "night",
        &task("a", "claude", fields, script),
    );
    fixture.finish(&mut scheduler);
    let survived = process::find_program(&names).unwrap().is_some();
    fs::write(service.with_extension("stop"), "").unwrap();
    wait_for(|| process::find_program(&names).unwrap().is_none());
    assert_eq!(
        progress(&scheduler, "night", "a"),
        (TaskStatus::Done, 1),
        "{}",
        find(&scheduler, "night", "a").outcome
    );
    assert!(survived);
}

/// Checks that a reader waits for a writer, but not for another reader.
#[test]
fn readers_share_and_writers_do_not() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    fixture.start(
        &mut scheduler,
        "write",
        &(task("a", "claude", "write = ['code']", "") + &task("b", "codex", "read = ['code']", "")),
    );
    assert_eq!(scheduler.reserve().unwrap(), ["write/a/1"]);

    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    fixture.start(
        &mut scheduler,
        "read",
        &(task("a", "claude", "read = ['code']", "") + &task("b", "codex", "read = ['code']", "")),
    );
    assert_eq!(scheduler.reserve().unwrap(), ["read/a/1", "read/b/1"]);
}

/// Checks that a usage limit stops one provider until the reset plus the margin, and not the other.
#[test]
fn quota_pauses_only_its_provider() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let script = "[[attempt]]\nlimit = true\nresets_at = '2026-12-24T03:00:00Z'\n[[attempt]]";
    let tasks = task("a", "claude", "write = ['code']", script)
        + &task("b", "claude", "", "")
        + &task("c", "codex", "", "")
        + &task("d", "codex", "depends_on = ['c']", "");
    fixture.start(&mut scheduler, "night", &tasks);
    fixture.settle(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Pending, 1));
    assert_eq!(progress(&scheduler, "night", "b"), (TaskStatus::Pending, 0));
    assert_eq!(progress(&scheduler, "night", "d"), (TaskStatus::Done, 1));
    fixture.finish(&mut scheduler);
    assert_eq!(fixture.clock.now(), time("2026-12-24T03:05:00Z"));
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 2));
    assert_eq!(progress(&scheduler, "night", "b"), (TaskStatus::Done, 1));
    assert_eq!(find(&scheduler, "night", "a").repairs, 0);
    let prompt = fs::read_to_string(host::prompt_file(&fixture.attempt("night/a/2"))).unwrap();
    assert!(prompt.contains("This is attempt 2") && prompt.contains("cut off by the provider"));
}

/// Checks that another provider can finish the work when one is at its usage limit.
#[test]
fn work_can_be_handed_over() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let script = "[[attempt]]\nlimit = true\nresets_at = '2026-12-24T03:00:00Z'\n[[attempt]]";
    let tasks = task("a", "claude", "write = ['code']\nmodel = 'opus'", script)
        + &task("b", "claude", "depends_on = ['a']", "");
    fixture.start(&mut scheduler, "night", &tasks);
    fixture.settle(&mut scheduler);
    let hand_over = |provider: &str| Request::HandOver {
        run: "night".to_owned(),
        task: "a".to_owned(),
        provider: provider.to_owned(),
    };
    let reply = request(&mut scheduler, hand_over("nobody"));
    assert!(matches!(reply, Reply::Error { .. }));
    let reply = request(&mut scheduler, hand_over("codex"));
    assert!(matches!(reply, Reply::Done { .. }));
    fixture.settle(&mut scheduler);
    // Only the task that was handed over goes on before the reset.
    assert!(fixture.clock.now() < time("2026-12-24T03:00:00Z"));
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 2));
    assert_eq!(progress(&scheduler, "night", "b"), (TaskStatus::Pending, 0));
    let work = find(&scheduler, "night", "a");
    assert_eq!(work.spec.provider, "codex");
    assert_ne!(work.choice.model.as_deref(), Some("opus"));
    let reply = request(&mut scheduler, hand_over("claude"));
    assert!(matches!(reply, Reply::Error { .. }));
}

/// Checks that a run waits for its time, and that a person can change its place until it starts.
#[test]
fn runs_can_be_arranged() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let quick = task("a", "claude", "", "");
    let late = format!("start_at = '2026-12-24T04:00:00Z'\n{quick}");
    fixture.start(&mut scheduler, "late", &late);
    fixture.start(&mut scheduler, "first", &quick);
    fixture.start(&mut scheduler, "second", &quick);
    let arrange = |run: &str, after: &[&str], start_at| Request::Arrange {
        run: run.to_owned(),
        provider: None,
        place: Arrangement {
            after: after.iter().map(ToString::to_string).collect(),
            start_at,
            ..Arrangement::default()
        },
    };
    let reply = request(&mut scheduler, arrange("first", &["second"], None));
    assert!(matches!(reply, Reply::Done { .. }));
    for refused in [
        arrange("second", &["first"], None),
        arrange("second", &["second"], None),
        arrange("second", &["nothing"], None),
    ] {
        let reply = request(&mut scheduler, refused);
        assert!(matches!(reply, Reply::Error { .. }), "{reply:?}");
    }
    assert_eq!(scheduler.reserve().unwrap(), ["second/a/1"]);
    fixture.settle(&mut scheduler);
    assert_eq!(progress(&scheduler, "first", "a"), (TaskStatus::Done, 1));
    assert_eq!(progress(&scheduler, "late", "a"), (TaskStatus::Pending, 0));
    let reply = request(&mut scheduler, arrange("first", &[], None));
    assert!(matches!(reply, Reply::Error { .. }));

    let earlier = time("2026-12-24T03:30:00Z");
    request(&mut scheduler, arrange("late", &[], Some(earlier)));
    fixture.finish(&mut scheduler);
    assert_eq!(fixture.clock.now(), earlier);
    assert_eq!(progress(&scheduler, "late", "a"), (TaskStatus::Done, 1));

    let wrong = handoff("wrong", "alpha", &format!("start_at = 'tonight'\n{quick}"));
    let reply = request(
        &mut scheduler,
        Request::Submit {
            text: wrong,
            by: "test".to_owned(),
        },
    );
    assert!(matches!(reply, Reply::Error { .. }));
}

/// Checks that a person can change the order of the queue and what a run says before it starts.
#[test]
fn the_queue_can_be_reordered() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    for run in ["one", "two", "three"] {
        fixture.start(&mut scheduler, run, &task("a", "claude", "", ""));
    }
    let place = Arrangement {
        order: ["three", "one", "two"].map(str::to_owned).to_vec(),
        ..Arrangement::default()
    };
    let run = "three".to_owned();
    let reply = request(
        &mut scheduler,
        Request::Arrange {
            run,
            provider: None,
            place,
        },
    );
    assert!(matches!(reply, Reply::Done { .. }), "{reply:?}");
    let revise = |run: &str| Request::Revise {
        run: run.to_owned(),
        title: "New name".to_owned(),
        brief: "New words.".to_owned(),
        choice: Some(ModelChoice {
            model: Some("small".to_owned()),
            effort: None,
        }),
    };
    let reply = request(&mut scheduler, revise("two"));
    assert!(matches!(reply, Reply::Done { .. }), "{reply:?}");
    let revised = find(&scheduler, "two", "a");
    assert_eq!(revised.spec.brief, "New words.");
    assert_eq!(revised.choice.model.as_deref(), Some("small"));
    let mut queue: Vec<_> = scheduler.state().runs.values().collect();
    queue.sort_by_key(|run| run.place());
    assert!(queue.iter().map(|run| &run.id).eq(["three", "one", "two"]));
    assert_eq!(scheduler.reserve().unwrap(), ["three/a/1"]);
    fixture.settle(&mut scheduler);
    let reply = request(&mut scheduler, revise("two"));
    assert!(matches!(reply, Reply::Error { .. }));
}

/// Checks that a review is a task like any other, also for what an older ettin saved.
#[test]
fn reviews_are_ordinary_work() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let finding = "[[attempt]]\nfindings = [{ severity = 'blocking', kind = 'technical', \
        description = 'It leaks.' }]";
    let tasks = task("do", "claude", "write = ['code']", "")
        + &task(
            "look",
            "codex",
            "depends_on = ['do']\nread = ['code']",
            finding,
        );
    fixture.start(&mut scheduler, "work", &tasks);
    fixture.finish(&mut scheduler);
    // What it found is there to read, and nothing goes back.
    assert_eq!(progress(&scheduler, "work", "do"), (TaskStatus::Done, 1));
    assert_eq!(progress(&scheduler, "work", "look"), (TaskStatus::Done, 1));

    let look = task("look", "codex", "reviews = 'work/do'\nread = ['code']", "");
    let texts = vec![handoff("check", "alpha", &look)];
    let reply = request(&mut scheduler, Request::Check { texts });
    assert!(matches!(reply, Reply::Error { .. }), "{reply:?}");

    let run = &scheduler.state().runs["work"];
    let mut old = serde_json::to_value(run).unwrap();
    old["tasks"][1]["spec"]["reviews"] = "earlier/do".into();
    old["tasks"][1]["review_cycles"] = 1.into();
    assert_eq!(
        &serde_json::from_value::<ettin::model::Run>(old).unwrap(),
        run
    );
}

/// Checks that the runs of one row take turns, while the rows of a person don't wait for each other.
#[test]
fn rows_take_turns() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let work = task("a", "claude", "write = ['code']", "");
    for run in ["one", "two", "three"] {
        fixture.start(&mut scheduler, run, &work);
    }
    let rows = |rows: &[(&str, u32)]| {
        let rows = rows.iter().map(|(id, row)| ((*id).to_owned(), *row));
        rows.collect::<std::collections::BTreeMap<_, _>>()
    };
    let arrange = |run: &str, provider: &str, place| Request::Arrange {
        run: run.to_owned(),
        provider: Some(provider.to_owned()),
        place,
    };
    // Two of them share the row below the first one.
    for run in ["two", "three"] {
        let place = Arrangement {
            rows: rows(&[("one", 0), (run, 1)]),
            ..Arrangement::default()
        };
        let reply = request(&mut scheduler, arrange(run, "claude", place));
        assert!(matches!(reply, Reply::Done { .. }), "{reply:?}");
    }
    // A new one goes in front of the last one, without any moment in which it could start elsewhere.
    let place = Arrangement {
        order: ["two", "", "three"].map(str::to_owned).to_vec(),
        rows: rows(&[("one", 0), ("two", 1), ("three", 1), ("", 1)]),
        ..Arrangement::default()
    };
    let text = handoff("new", "alpha", &work);
    let reply = request(&mut scheduler, Request::Add { text, place });
    assert!(matches!(reply, Reply::Submitted { .. }), "{reply:?}");
    let state = scheduler.state();
    let task = &state.runs["new"].tasks[0];
    assert_eq!(
        engine::waiting_reason(state, &state.runs["new"], task, fixture.clock.now()),
        None
    );
    assert_eq!(scheduler.reserve().unwrap(), ["one/a/1", "two/a/1"]);
    // The other agent doesn't wait for the folder either if a person put the work there.
    let place = Arrangement {
        rows: rows(&[("three", 0)]),
        ..Arrangement::default()
    };
    let reply = request(&mut scheduler, arrange("three", "codex", place));
    assert!(matches!(reply, Reply::Done { .. }), "{reply:?}");
    assert_eq!(scheduler.reserve().unwrap(), ["three/a/1"]);
    assert_eq!(find(&scheduler, "three", "a").spec.provider, "codex");
    for id in ["one/a/1", "two/a/1", "three/a/1"] {
        scheduler.launch(id).unwrap();
    }
    // The new one is behind another one of its row, although it could work next to the first.
    assert!(scheduler.reserve().unwrap().is_empty());
    fixture.finish(&mut scheduler);
    assert!(scheduler.state().runs["new"].is_done());
}

/// Submits and approves one short run per name in `runs`, and puts all of them into one row of Claude.
fn row(fixture: &Fixture, scheduler: &mut Scheduler, runs: &[&str]) {
    for run in runs {
        fixture.start(scheduler, run, &task("a", "claude", "", ""));
        // Runs of the same moment would be sorted by their names.
        let later = fixture.clock.now() + jiff::SignedDuration::from_secs(1);
        fixture.clock.advance_to(later);
    }
}

/// Puts `run` below `beside` into the given row of `provider`.
fn put(
    scheduler: &mut Scheduler,
    run: &str,
    provider: &str,
    row: u32,
    beside: Option<&str>,
) -> Reply {
    let place = Arrangement {
        rows: [(run.to_owned(), row)].into(),
        beside: beside.map(str::to_owned),
        ..Arrangement::default()
    };
    let request = Request::Arrange {
        run: run.to_owned(),
        provider: Some(provider.to_owned()),
        place,
    };
    scheduler.handle(request).unwrap()
}

/// Puts `run` on hold, and with `row` also everything behind it.
fn hold(scheduler: &mut Scheduler, run: &str, row: bool) {
    let run = run.to_owned();
    request(scheduler, Request::Pause { run, row });
}

/// Launches everything that can start now and returns it, without waiting for its end.
fn next(scheduler: &mut Scheduler) -> Vec<String> {
    let reserved = scheduler.reserve().unwrap();
    for id in &reserved {
        scheduler.launch(id).unwrap();
    }
    reserved
}

/// Checks that a run starts together with the one that it stands below, for both agents, and that nothing
/// slips into the gap in front of it.
#[test]
fn columns_start_together() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    row(
        &fixture,
        &mut scheduler,
        &["a", "b", "same", "behind", "other"],
    );
    for (run, provider, beside) in [
        ("same", "claude", Some("b")),
        ("behind", "claude", None),
        ("other", "codex", Some("b")),
    ] {
        let reply = put(&mut scheduler, run, provider, 1, beside);
        assert!(matches!(reply, Reply::Done { .. }), "{reply:?}");
    }
    // A circle over the row changes nothing.
    let reply = put(&mut scheduler, "a", "claude", 0, Some("behind"));
    assert!(!matches!(reply, Reply::Done { .. }), "{reply:?}");
    assert_eq!(scheduler.state().runs["a"].beside, None);

    assert_eq!(next(&mut scheduler), ["a/a/1"]);
    let wait = |scheduler: &Scheduler, id: &str| {
        let run = &scheduler.state().runs[id];
        engine::waiting_reason(scheduler.state(), run, &run.tasks[0], fixture.clock.now())
    };
    assert_eq!(
        wait(&scheduler, "other"),
        Some(Wait::Beside("b".to_owned()))
    );
    assert_eq!(
        wait(&scheduler, "behind"),
        Some(Wait::Behind("same".to_owned()))
    );
    common::wait_for(|| {
        scheduler.observe().unwrap();
        scheduler.state().runs["a"].is_done()
    });
    assert_eq!(next(&mut scheduler), ["b/a/1", "same/a/1", "other/a/1"]);
    fixture.finish(&mut scheduler);
    let runs = &scheduler.state().runs;
    assert!(runs.values().all(ettin::model::Run::is_done));
}

/// Checks that one way of holding a run lets its row go on and the other one stops it, without any effect
/// on other rows.
#[test]
fn rows_pass_or_stop_at_a_held_run() {
    for stops in [false, true] {
        let fixture = Fixture::new();
        let mut scheduler = fixture.open();
        row(
            &fixture,
            &mut scheduler,
            &["held", "behind", "below", "free"],
        );
        put(&mut scheduler, "below", "codex", 0, Some("held"));
        put(&mut scheduler, "free", "claude", 1, None);
        hold(&mut scheduler, "held", stops);
        fixture.finish(&mut scheduler);
        let done = |scheduler: &Scheduler, id: &str| scheduler.state().runs[id].is_done();
        assert!(done(&scheduler, "free") && !done(&scheduler, "held"));
        assert_eq!(done(&scheduler, "behind"), !stops);
        assert_eq!(done(&scheduler, "below"), !stops);
        let run = "held".to_owned();
        request(&mut scheduler, Request::Resume { run });
        fixture.finish(&mut scheduler);
        assert!(
            ["held", "behind", "below"]
                .iter()
                .all(|id| done(&scheduler, id))
        );
    }
}

/// Checks that a run stays in its column when the one above it is cancelled or moves away.
#[test]
fn columns_outlive_their_runs() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    row(&fixture, &mut scheduler, &["a", "b", "c", "d", "below"]);
    let above = |scheduler: &Scheduler| scheduler.state().runs["below"].beside.clone();
    put(&mut scheduler, "below", "codex", 0, Some("b"));
    let run = "b".to_owned();
    request(&mut scheduler, Request::Cancel { run });
    assert_eq!(above(&scheduler).as_deref(), Some("c"));
    put(&mut scheduler, "c", "claude", 1, None);
    assert_eq!(above(&scheduler).as_deref(), Some("d"));
    // Nothing comes to the last place, so it is free.
    put(&mut scheduler, "d", "codex", 1, None);
    assert_eq!(above(&scheduler), None);
    fixture.finish(&mut scheduler);
    assert!(scheduler.state().runs["below"].is_done());
}

/// Checks the growing waits without a reported reset, and that a person is needed in the end.
#[test]
fn unknown_resets_back_off_and_halt() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    fixture.start(
        &mut scheduler,
        "night",
        &task("a", "claude", "", "[[attempt]]\nlimit = true"),
    );
    fixture.finish(&mut scheduler);
    // The sixth limit in a row halts, after waits of 30, 60, 120, 120 and 120 minutes.
    assert_eq!(fixture.clock.now(), time("2026-12-24T08:30:00Z"));
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Pending, 6));
    assert!(scheduler.state().providers["claude"].halted.is_some());
}

/// Checks that a worker is ended as soon as it costs extra, and that this isn't its failure.
#[test]
fn paid_overage_ends_the_worker() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let never = fixture.path("alpha", "never");
    let script = format!(
        "[[attempt]]\noverage = true\nresets_at = '2026-12-24T02:00:00Z'\nwait_for = '{}'\n[[attempt]]",
        never.display()
    );
    fixture.start(&mut scheduler, "night", &task("a", "claude", "", &script));
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 2));
    assert_eq!(find(&scheduler, "night", "a").repairs, 0);
    assert_eq!(fixture.clock.now(), time("2026-12-24T02:05:00Z"));
}

/// Checks that overage noticed only after a good result still pauses the provider.
#[test]
fn late_overage_pauses_the_provider() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let script = "[[attempt]]\noverage = true\nresets_at = '2026-12-24T02:00:00Z'";
    fixture.start(&mut scheduler, "night", &task("a", "claude", "", script));
    let id = scheduler.reserve().unwrap().remove(0);
    scheduler.launch(&id).unwrap();
    wait_for(|| host::exit_file(&fixture.attempt(&id)).exists());
    let Some(Claim::Host(host)) = claim::read(&fixture.attempt(&id)).unwrap() else {
        panic!()
    };
    wait_for(|| !process::is_alive(host));
    scheduler.observe().unwrap();
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 1));
    assert_eq!(
        scheduler.state().providers["claude"].paused_until,
        Some(time("2026-12-24T02:05:00Z"))
    );
}

/// Checks that a service error waits while other work goes on, and that a lost sign-in halts.
#[test]
fn service_errors_wait_and_sign_in_halts() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let tasks = task(
        "a",
        "claude",
        "",
        "[[attempt]]\nunavailable = true\n[[attempt]]",
    ) + &task("b", "claude", "", "")
        + &task(
            "c",
            "claude",
            "depends_on = ['a']",
            "[[attempt]]\nsigned_out = true\n[[attempt]]",
        )
        + &task("d", "codex", "", "");
    fixture.start(&mut scheduler, "night", &tasks);
    fixture.finish(&mut scheduler);
    assert_eq!(fixture.clock.now(), time("2026-12-24T01:05:00Z"));
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 2));
    assert_eq!(progress(&scheduler, "night", "b"), (TaskStatus::Done, 1));
    assert_eq!(progress(&scheduler, "night", "c"), (TaskStatus::Pending, 1));
    assert_eq!(progress(&scheduler, "night", "d"), (TaskStatus::Done, 1));

    // The halt survives a restart and ends only on request.
    drop(scheduler);
    let mut scheduler = fixture.open();
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "c"), (TaskStatus::Pending, 1));
    request(
        &mut scheduler,
        Request::ResumeProvider {
            provider: "claude".to_owned(),
        },
    );
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "c"), (TaskStatus::Done, 2));
}

/// Checks that technical failures get one repair, then hold back everything that depends on them.
#[test]
fn one_repair_then_partial() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let tasks = task(
        "a",
        "claude",
        "",
        "[[attempt]]\nstatus = 'partial'\nfailure = 'technical'",
    ) + &task("b", "claude", "depends_on = ['a']", "")
        + &task("c", "codex", "", "[[attempt]]\ncrash = 7\n[[attempt]]");
    fixture.start(&mut scheduler, "night", &tasks);
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Partial, 2));
    assert_eq!(progress(&scheduler, "night", "b"), (TaskStatus::Pending, 0));
    assert_eq!(progress(&scheduler, "night", "c"), (TaskStatus::Done, 2));
}

/// Checks that open decisions aren't retried, and that requested retries have a limit.
#[test]
fn decisions_wait_for_a_person() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    fixture.start(
        &mut scheduler,
        "night",
        &task(
            "a",
            "claude",
            "",
            "[[attempt]]\nstatus = 'blocked'\nfailure = 'decision'",
        ),
    );
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Blocked, 1));
    let retry = Request::Retry {
        run: "night".to_owned(),
        task: "a".to_owned(),
        answer: None,
    };
    for attempts in 2..=4 {
        assert!(matches!(
            request(&mut scheduler, retry.clone()),
            Reply::Done { .. }
        ));
        fixture.finish(&mut scheduler);
        assert_eq!(
            progress(&scheduler, "night", "a"),
            (TaskStatus::Blocked, attempts)
        );
    }
    assert!(matches!(
        request(&mut scheduler, retry),
        Reply::Error {
            code: ErrorCode::Conflict,
            ..
        }
    ));
}

/// Runs one task that claims success and returns how its first attempt was judged.
fn judge_claim(fields: &str, script: &str, broken: bool) -> Vec<String> {
    let fixture = Fixture::new();
    if broken {
        fs::write(fixture.path("alpha", "code/broken"), "").unwrap();
    }
    let mut scheduler = fixture.open();
    fixture.start(
        &mut scheduler,
        "night",
        &task("a", "claude", fields, script),
    );
    fixture.finish(&mut scheduler);
    // The repair repeats the same claim, so it has to fail as well.
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Partial, 2));
    match &scheduler.state().attempts["night/a/1"].phase {
        Phase::Finished { gaps, .. } => gaps.clone(),
        other => panic!("unexpected phase {other:?}"),
    }
}

/// Checks that claims without matching evidence are rejected, each for the right reason.
#[test]
fn claims_need_evidence() {
    let write = "write = ['code']\nchecks = ['build']";
    assert_eq!(
        judge_claim(write, "", false),
        ["The check 'build' was not run."]
    );
    let failed = "[[attempt]]\ncheck = ['build']";
    assert_eq!(
        judge_claim(write, failed, true),
        ["The last check 'build' failed."]
    );
    let stale = "[[attempt]]\ncheck = ['build']\nedit_after = ['asset.bin']";
    assert_eq!(
        judge_claim(write, stale, false),
        ["Files changed after the last check 'build'."]
    );
    let unmet = "[[attempt]]\nunmet = true";
    assert_eq!(
        judge_claim("criteria = ['works']", unmet, false),
        ["The criterion 'works' is not met or has no evidence."]
    );
    let rogue = "[[attempt]]\nedit = ['rogue.txt']";
    assert_eq!(
        judge_claim("read = ['code']", rogue, false),
        ["The read-only workspace 'code' changed during the task."]
    );
}

/// Checks that a repair can't lean on the checks of the attempt before it.
#[test]
fn evidence_belongs_to_its_attempt() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let script = "[[attempt]]\ncheck = ['build']\nunmet = true\n[[attempt]]";
    fixture.start(
        &mut scheduler,
        "night",
        &task(
            "a",
            "claude",
            "write = ['code']\nchecks = ['build']\ncriteria = ['works']",
            script,
        ),
    );
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Partial, 2));
    assert!(
        find(&scheduler, "night", "a")
            .outcome
            .contains("was not run")
    );
}

/// Checks that generated folders don't make evidence stale.
#[test]
fn ignored_folders_do_not_count() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path("alpha", "code/Binaries")).unwrap();
    let mut scheduler = fixture.open();
    let script = "[[attempt]]\ncheck = ['build']\nedit_after = ['Binaries/game.dll']";
    fixture.start(
        &mut scheduler,
        "night",
        &task(
            "a",
            "claude",
            "write = ['code']\nchecks = ['build']",
            script,
        ),
    );
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 1));
}

/// Lets the check called `name` of the project `alpha` write new output into the project each time.
fn add_writing_check(fixture: &Fixture, name: &str) {
    let file = fixture.home.project_file("alpha");
    let text = fs::read_to_string(&file).unwrap();
    let check = format!(
        "[checks.{name}]\nprogram = 'cmd.exe'\nargs = ['/d', '/c', 'echo %time%%random%>>{name}.out']\n\
        workspace = 'code'\n"
    );
    fs::write(&file, text + &check).unwrap();
}

/// Checks that the files which checks write themselves don't make any evidence stale.
#[test]
fn output_of_checks_does_not_count() {
    let fixture = Fixture::new();
    add_writing_check(&fixture, "compile");
    add_writing_check(&fixture, "test");
    let mut scheduler = fixture.open();
    let both = "checks = ['compile', 'test']";
    let script = "[[attempt]]\ncheck = ['compile', 'test']";
    let tasks = task(
        "work",
        "claude",
        &format!("write = ['code']\n{both}"),
        script,
    ) + &task(
        "review",
        "codex",
        &format!("depends_on = ['work']\nread = ['code']\n{both}"),
        script,
    );
    fixture.start(&mut scheduler, "night", &tasks);
    fixture.finish(&mut scheduler);
    for id in ["work", "review"] {
        let outcome = &find(&scheduler, "night", id).outcome;
        assert_eq!(
            progress(&scheduler, "night", id),
            (TaskStatus::Done, 1),
            "{outcome}"
        );
    }
}

/// Checks that an edit after the checks still makes them stale, whatever they wrote themselves.
#[test]
fn edits_after_checks_count() {
    let fixture = Fixture::new();
    add_writing_check(&fixture, "compile");
    let mut scheduler = fixture.open();
    let script = "[[attempt]]\ncheck = ['build', 'compile']\nedit_after = ['late.txt']";
    let fields = "write = ['code']\nchecks = ['build', 'compile']";
    fixture.start(
        &mut scheduler,
        "night",
        &task("a", "claude", fields, script),
    );
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Partial, 2));
}

/// Checks that readers take turns if one of them runs a check, whose output the other would notice.
#[test]
fn checks_keep_other_readers_out() {
    let fixture = Fixture::new();
    let gate = fixture.path("alpha", "gate");
    let mut scheduler = fixture.open();
    let script = format!(
        "[[attempt]]\ncheck = ['build']\nwait_for = '{}'",
        gate.display()
    );
    let tasks = task(
        "a",
        "claude",
        "read = ['code']\nchecks = ['build']",
        &script,
    ) + &task("b", "codex", "read = ['code']", "");
    fixture.start(&mut scheduler, "night", &tasks);
    scheduler.tick().unwrap();
    assert_eq!(progress(&scheduler, "night", "b"), (TaskStatus::Pending, 0));
    fs::write(&gate, "").unwrap();
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "b"), (TaskStatus::Done, 1));
}

/// Checks that the answer to a question reaches the agent.
#[test]
fn answers_reach_the_agent() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let script = "[[attempt]]\nstatus = 'blocked'\nfailure = 'decision'\nsummary = 'MIT or GPL?'\n[[attempt]]";
    fixture.start(&mut scheduler, "night", &task("a", "claude", "", script));
    fixture.finish(&mut scheduler);
    let retry = Request::Retry {
        run: "night".to_owned(),
        task: "a".to_owned(),
        answer: Some("Take MIT.".to_owned()),
    };
    assert!(matches!(request(&mut scheduler, retry), Reply::Done { .. }));
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 2));
    let prompt = fs::read_to_string(fixture.attempt("night/a/2").join("prompt.md")).unwrap();
    assert!(
        prompt.contains("MIT or GPL?") && prompt.contains("Take MIT."),
        "{prompt}"
    );
}

/// Checks that a person can take a rejected result as it is, and that the work after it goes on.
#[test]
fn accepted_work_lets_others_go_on() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let tasks = task(
        "a",
        "claude",
        "criteria = ['works']",
        "[[attempt]]\nunmet = true",
    ) + &task("b", "codex", "depends_on = ['a']", "");
    fixture.start(&mut scheduler, "night", &tasks);
    let accept = |scheduler: &mut Scheduler| {
        let (run, task) = ("night".to_owned(), "a".to_owned());
        request(scheduler, Request::Accept { run, task })
    };
    assert!(matches!(accept(&mut scheduler), Reply::Error { .. }));
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "b"), (TaskStatus::Pending, 0));
    assert!(matches!(accept(&mut scheduler), Reply::Done { .. }));
    fixture.finish(&mut scheduler);
    assert!(scheduler.state().runs["night"].is_done());
}

/// Checks that a cancelled run ends its agent, frees what it held and never comes back.
#[test]
fn cancelled_runs_end_for_good() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let forever = format!(
        "[[attempt]]\nwait_for = '{}'",
        fixture.path("alpha", "never").display()
    );
    let tasks = task("a", "claude", "write = ['code']", &forever)
        + &task("b", "claude", "depends_on = ['a']", "");
    fixture.start(&mut scheduler, "night", &tasks);
    wait_for(|| {
        scheduler.tick().unwrap();
        let mut open = scheduler.state().open_attempts();
        open.any(|attempt| matches!(attempt.phase, Phase::Running { .. }))
    });
    let night = || "night".to_owned();
    let done = request(&mut scheduler, Request::Cancel { run: night() });
    assert!(matches!(done, Reply::Done { .. }));
    fixture.start(
        &mut scheduler,
        "next",
        &task("a", "claude", "write = ['code']", ""),
    );
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "next", "a"), (TaskStatus::Done, 1));
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Partial, 1));
    assert_eq!(progress(&scheduler, "night", "b"), (TaskStatus::Pending, 0));
    for refused in [
        Request::Resume { run: night() },
        Request::Retry {
            run: night(),
            task: "a".to_owned(),
            answer: None,
        },
    ] {
        assert!(matches!(
            request(&mut scheduler, refused),
            Reply::Error { .. }
        ));
    }
}

/// Checks a crash after the reservation was saved but before any process was started.
#[test]
fn crash_before_the_host_starts() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    fixture.start(
        &mut scheduler,
        "night",
        &task("a", "claude", "write = ['code']", ""),
    );
    assert_eq!(scheduler.reserve().unwrap(), ["night/a/1"]);
    drop(scheduler);

    let mut scheduler = fixture.open();
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 2));
    assert_eq!(
        claim::read(&fixture.attempt("night/a/1")).unwrap(),
        Some(Claim::Withdrawn)
    );
}

/// Checks a crash right after the host was started, when nobody knows yet whether it runs.
#[test]
fn crash_before_the_host_claims() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    fixture.start(
        &mut scheduler,
        "night",
        &task("a", "claude", "write = ['code']", ""),
    );
    let id = scheduler.reserve().unwrap().remove(0);
    scheduler.launch(&id).unwrap();
    drop(scheduler);

    let mut scheduler = fixture.open();
    fixture.finish(&mut scheduler);
    // Either side may win the claim, but only one agent may ever have run.
    assert_eq!(progress(&scheduler, "night", "a").0, TaskStatus::Done);
    let ran = |id: &String| host::stream_file(&fixture.attempt(id)).exists();
    assert_eq!(order(&scheduler).iter().filter(|id| ran(id)).count(), 1);
}

/// Checks that a host that shows up too late doesn't start an agent.
#[test]
fn late_host_backs_off() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    fixture.start(
        &mut scheduler,
        "night",
        &task("a", "claude", "write = ['code']", ""),
    );
    let id = scheduler.reserve().unwrap().remove(0);
    let folder = fixture.attempt(&id);
    claim::take(&folder, Claim::Withdrawn).unwrap();
    scheduler.launch(&id).unwrap();
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 2));
    assert!(!host::stream_file(&folder).exists());
}

/// Checks that a restart adopts a running worker, and also one that ended while nobody looked.
#[test]
fn restart_adopts_workers() {
    for ends_unseen in [false, true] {
        let fixture = Fixture::new();
        let mut scheduler = fixture.open();
        let gate = fixture.path("alpha", "gate");
        let script = format!("[[attempt]]\nwait_for = '{}'", gate.display());
        fixture.start(
            &mut scheduler,
            "night",
            &(task("a", "claude", "write = ['code']", &script)
                + &task("b", "claude", "depends_on = ['a']", "")),
        );
        wait_for(|| {
            scheduler.tick().unwrap();
            matches!(
                scheduler.state().attempts["night/a/1"].phase,
                Phase::Running { .. }
            )
        });
        drop(scheduler);
        if ends_unseen {
            fs::write(&gate, "").unwrap();
            wait_for(|| host::exit_file(&fixture.attempt("night/a/1")).exists());
        }
        let mut scheduler = fixture.open();
        scheduler.tick().unwrap();
        fs::write(&gate, "").unwrap();
        fixture.finish(&mut scheduler);
        assert_eq!(order(&scheduler), ["night/a/1", "night/b/1"]);
        assert_eq!(progress(&scheduler, "night", "b"), (TaskStatus::Done, 1));
    }
}

/// Checks that the time limit ends the agent together with its host.
#[test]
fn time_limit_ends_the_whole_worker() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let gate = fixture.path("alpha", "gate");
    let script = format!("[[attempt]]\nwait_for = '{}'\n[[attempt]]", gate.display());
    fixture.start(
        &mut scheduler,
        "night",
        &task("a", "claude", "write = ['code']", &script),
    );
    let stream = host::stream_file(&fixture.attempt("night/a/1"));
    wait_for(|| {
        scheduler.tick().unwrap();
        stream.exists()
    });
    fixture.clock.advance_to(time("2026-12-24T04:30:00Z"));
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 2));
    // If the first agent were still alive, it would go on now and report a result.
    fs::write(gate, "").unwrap();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(fs::read_to_string(stream).unwrap(), "");
}

/// Checks that no work starts after the window, and that a restart doesn't extend it.
#[test]
fn window_closes_until_approved_again() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let limit = "[[attempt]]\nlimit = true\nresets_at = '2026-12-24T03:00:00Z'\n[[attempt]]";
    let text = handoff(
        "night",
        "alpha",
        &("window_hours = 1\n".to_owned() + &task("a", "claude", "", limit)),
    );
    submit(&mut scheduler, &text);
    approve(&mut scheduler, "night");
    fixture.settle(&mut scheduler);
    fixture.clock.advance_to(time("2026-12-24T03:05:00Z"));
    drop(scheduler);
    let mut scheduler = fixture.open();
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Pending, 1));
    approve(&mut scheduler, "night");
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 2));
}

/// Checks that a paused run finishes its current work, and continues after a restart and a resume.
#[test]
fn pause_and_resume() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    fixture.start(
        &mut scheduler,
        "night",
        &(task("a", "claude", "", "") + &task("b", "claude", "", "")),
    );
    scheduler.tick().unwrap();
    request(
        &mut scheduler,
        Request::Pause {
            run: "night".to_owned(),
            row: false,
        },
    );
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 1));
    drop(scheduler);
    let mut scheduler = fixture.open();
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "b"), (TaskStatus::Pending, 0));
    request(
        &mut scheduler,
        Request::Resume {
            run: "night".to_owned(),
        },
    );
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "b"), (TaskStatus::Done, 1));
}

/// Checks that only one scheduler can use a home folder.
#[test]
fn second_scheduler_is_refused() {
    let fixture = Fixture::new();
    let first = fixture.open();
    let second = Scheduler::open(fixture.home.clone(), fixture.clock.clone(), "ettin".into());
    assert!(matches!(second, Err(SchedulerError::AlreadyRunning)));
    drop(first);
    fixture.open();
}

/// Checks that an agent that can't be started is given up after three tries.
#[test]
fn missing_agent_blocks_the_task() {
    let fixture = Fixture::new();
    let settings = "[providers.claude]\nadapter = 'fake'\nprogram = 'C:\\missing\\agent.exe'\n";
    fs::write(fixture.home.path().join("config.toml"), settings).unwrap();
    let mut scheduler = fixture.open();
    fixture.start(&mut scheduler, "night", &task("a", "claude", "", ""));
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Blocked, 3));
}

/// Checks that a bad handoff is refused with all its problems at once.
#[test]
fn bad_handoffs_are_refused() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let tasks = task("a", "claude", "depends_on = ['b']\nwrite = ['secrets']", "")
        + &task(
            "b",
            "gemini",
            "depends_on = ['a', 'ghost']\nchecks = ['deploy']",
            "",
        )
        + &task("A", "claude", "", "")
        + &task("../up", "claude", "", "")
        + &task("nul", "claude", "", "");
    let reply = request(
        &mut scheduler,
        Request::Submit {
            text: handoff("night", "alpha", &tasks),
            by: "test".to_owned(),
        },
    );
    let Reply::Error {
        code: ErrorCode::Refused,
        message,
    } = reply
    else {
        panic!("unexpected reply {reply:?}")
    };
    for problem in [
        "'../up' is not a valid ID",
        "'nul' is a name that Windows reserves",
        "task 'A' appears twice",
        "unknown workspace 'secrets'",
        "unknown provider 'gemini'",
        "unknown task 'ghost'",
        "unknown check 'deploy'",
        "wait for each other: a, b",
    ] {
        assert!(
            message.contains(problem),
            "'{problem}' is missing in: {message}"
        );
    }
    let outside = handoff("night", "../../alpha", &task("a", "claude", "", ""));
    let reply = request(
        &mut scheduler,
        Request::Submit {
            text: outside,
            by: "test".to_owned(),
        },
    );
    assert!(matches!(
        reply,
        Reply::Error {
            code: ErrorCode::Refused,
            ..
        }
    ));
    assert!(scheduler.state().runs.is_empty());
}

/// Checks that the morning report tells the whole story without secrets.
///
/// Run it with `--nocapture` to read the report.
#[test]
fn morning_report() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let secret = "[[attempt]]\nlimit = true\nresets_at = '2026-12-24T03:00:00Z'\n[[attempt]]\nsummary = 'Told me@example.com about sk-ant-abcdefgh12345678.'\nfindings = [{ severity = 'minor', kind = 'technical', description = 'A typo is left.' }]";
    let tasks = task(
        "build",
        "claude",
        "write = ['code']\nchecks = ['build']",
        "[[attempt]]\ncheck = ['build']",
    ) + &task("study", "codex", "", secret)
        + &task(
            "choose",
            "claude",
            "",
            "[[attempt]]\nstatus = 'blocked'\nfailure = 'decision'\nsummary = 'Two licenses would work.'",
        )
        + &task("apply", "claude", "depends_on = ['choose']", "");
    fixture.start(&mut scheduler, "night", &tasks);
    fixture.finish(&mut scheduler);
    let Reply::Report { text } = request(
        &mut scheduler,
        Request::Report {
            run: "night".to_owned(),
        },
    ) else {
        panic!()
    };
    println!("{text}");
    for part in [
        "2 of 4 tasks done",
        "Two licenses would work.",
        "A typo is left.",
        "waiting for 'choose', which is blocked",
        "Told <email> about <secret>.",
    ] {
        assert!(text.contains(part), "'{part}' is missing in: {text}");
    }
    assert!(!text.contains("example.com") && !text.contains("sk-ant"));
    assert!(fixture.home.report("alpha", "night").exists());
}

/// Checks that a run keeps its own copies of the documents, and that no handoff can reach others.
#[test]
fn documents_are_copied_into_the_run() {
    let fixture = Fixture::new();
    let project = fixture.home.path().join("projects/alpha/project.toml");
    let notes = fixture.path("alpha", "notes");
    fs::create_dir_all(notes.join("deep")).unwrap();
    fs::write(notes.join("deep/plan.md"), "first plan").unwrap();
    let rules = fixture.path("alpha", "rules.md");
    fs::write(&rules, "be kind").unwrap();
    fs::write(fixture.path("alpha", "secret.txt"), "hidden").unwrap();
    let offered = format!(
        "\n[documents]\nnotes = '{}'\nrules = '{}'\n",
        notes.display(),
        rules.display()
    );
    fs::write(&project, fs::read_to_string(&project).unwrap() + &offered).unwrap();

    let mut scheduler = fixture.open();
    let ask = |id: &str, documents: &str| {
        let tasks = format!("documents = [{documents}]\n") + &task("a", "claude", "", "");
        handoff(id, "alpha", &tasks)
    };
    for bad in [
        "'notes/../secret.txt'",
        "'notes/missing.md'",
        "'notes'",
        "'other/x.md'",
        "'rules/x'",
    ] {
        let text = ask("bad", bad);
        let by = "test".to_owned();
        let reply = request(&mut scheduler, Request::Submit { text, by });
        assert!(
            matches!(&reply, Reply::Error { code: ErrorCode::Refused, message } if message.contains("document '")),
            "{bad}: {reply:?}"
        );
    }
    assert!(!fixture.home.run("alpha", "bad").exists());

    let text = ask("night", "'notes/deep/plan.md', 'rules'");
    assert!(submit(&mut scheduler, &text));
    assert!(!submit(&mut scheduler, &text));
    // An edit after the submission must neither reach the agent nor pass as the same plan.
    fs::write(notes.join("deep/plan.md"), "second plan").unwrap();
    let by = "test".to_owned();
    let changed = request(
        &mut scheduler,
        Request::Submit {
            text: text.clone(),
            by,
        },
    );
    assert!(matches!(
        changed,
        Reply::Error {
            code: ErrorCode::Conflict,
            ..
        }
    ));
    approve(&mut scheduler, "night");
    fixture.finish(&mut scheduler);
    let task = find(&scheduler, "night", "a");
    assert_eq!(task.status, TaskStatus::Done, "{}", task.outcome);
    let folder = fixture.home.documents("alpha", "night");
    let read = |file: &str| fs::read_to_string(folder.join(file)).unwrap();
    assert_eq!(read("notes/deep/plan.md"), "first plan");
    assert_eq!(read("rules/rules.md"), "be kind");
    let prompt = fs::read_to_string(host::prompt_file(&fixture.attempt("night/a/1"))).unwrap();
    assert!(prompt.contains(&format!("{} (read only)", folder.display())));
    let kept = fs::read_to_string(fixture.home.handoff("alpha", "night")).unwrap();
    assert_eq!(kept, text);
}

/// Checks that another spelling of a project isn't taken for another project.
#[test]
fn projects_have_one_spelling() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let text = handoff("night", "Alpha", &task("a", "claude", "", ""));
    let by = "test".to_owned();
    let reply = request(&mut scheduler, Request::Submit { text, by });
    assert!(
        matches!(&reply, Reply::Error { code: ErrorCode::Refused, message } if message.contains("spelled 'alpha'")),
        "{reply:?}"
    );
}

/// Returns a handoff for the project `alpha` that waits for the runs in `after`.
fn chained(run: &str, after: &str, tasks: &str) -> String {
    handoff(run, "alpha", &format!("after = [{after}]\n{tasks}"))
}

/// Submits several handoffs at once.
fn submit_all(scheduler: &mut Scheduler, texts: &[String]) -> Reply {
    let texts = texts.to_vec();
    let by = "test".to_owned();
    request(scheduler, Request::SubmitAll { texts, by })
}

/// Switches on that new runs of `project` start by themselves.
fn start_automatically(scheduler: &mut Scheduler, project: &str) {
    let project = project.to_owned();
    let automatic = true;
    request(scheduler, Request::SetAutomatic { project, automatic });
}

/// Checks a whole night: a batch in any order starts by itself and keeps the order it asks for.
#[test]
fn batch_runs_in_the_order_of_after() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    start_automatically(&mut scheduler, "alpha");
    let edit = |id: &str| task(id, "claude", "write = ['code']", "");
    let review = task("check", "codex", "read = ['code']", "");
    let texts = [
        chained("third", "'second'", &edit("a")),
        chained("second", "'first'", &(edit("a") + &review)),
        handoff("first", "alpha", &(edit("a") + &review)),
        handoff("aside", "beta", &edit("a")),
    ];
    let reply = submit_all(&mut scheduler, &texts);
    let Reply::Batch { created, .. } = reply else {
        panic!("unexpected reply {reply:?}");
    };
    assert_eq!(created, ["first", "second", "third", "aside"]);
    let run = &scheduler.state().runs["third"];
    assert!(run.automatic && run.approved_at.is_some());
    // The other project wasn't switched on, so its run still needs a person.
    assert!(scheduler.state().runs["aside"].approved_at.is_none());

    drop(scheduler);
    let mut scheduler = fixture.open();
    fixture.finish(&mut scheduler);
    for run in ["first", "second", "third"] {
        assert!(scheduler.state().runs[run].is_done(), "{run}");
    }
    assert_eq!(scheduler.state().runs["aside"].tasks[0].attempts, 0);
    let prompt = fs::read_to_string(host::prompt_file(&fixture.attempt("second/a/1"))).unwrap();
    assert!(prompt.contains("# Earlier run first"), "{prompt}");
}

/// Checks that a failed run holds back those that build on it, and nothing else.
#[test]
fn failure_holds_back_what_follows() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    start_automatically(&mut scheduler, "alpha");
    let stuck = "[[attempt]]\nstatus = 'blocked'\nfailure = 'decision'\n[[attempt]]";
    let texts = [
        handoff("first", "alpha", &task("a", "claude", "", stuck)),
        chained("next", "'first'", &task("a", "claude", "", "")),
        handoff("other", "alpha", &task("a", "claude", "", "")),
    ];
    submit_all(&mut scheduler, &texts);
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "next", "a"), (TaskStatus::Pending, 0));
    assert_eq!(progress(&scheduler, "other", "a"), (TaskStatus::Done, 1));
    assert!(!engine::has_work(scheduler.state(), fixture.clock.now()));
    let show = Request::Show {
        run: "next".to_owned(),
    };
    let Reply::Run { run } = request(&mut scheduler, show) else {
        panic!("the run is missing");
    };
    let waiting = run.tasks[0].waiting.as_deref();
    assert_eq!(
        waiting,
        Some("waiting for handoff 'first', which needs attention")
    );
    let (run, task) = ("first".to_owned(), "a".to_owned());
    request(
        &mut scheduler,
        Request::Retry {
            run,
            task,
            answer: None,
        },
    );
    assert!(engine::has_work(scheduler.state(), fixture.clock.now()));
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "next", "a"), (TaskStatus::Done, 1));
}

/// Checks that a batch with any mistake adds nothing, and that a check never does.
#[test]
fn batches_are_all_or_nothing() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let plain = |id: &str| handoff(id, "alpha", &task("a", "claude", "", ""));
    let waits = |id: &str, after: &str| chained(id, after, &task("a", "claude", "", ""));
    for (texts, problem) in [
        (vec![plain("a"), waits("b", "'c'")], "unknown run 'c'"),
        (
            vec![waits("a", "'b'"), waits("b", "'a'")],
            "wait for each other",
        ),
        (vec![waits("a", "'a'")], "wait for each other"),
        (vec![plain("a"), plain("A")], "used twice"),
        (vec![plain("a"), "id = 'b'".to_owned()], "number 2"),
    ] {
        let reply = submit_all(&mut scheduler, &texts);
        let Reply::Error { message, .. } = reply else {
            panic!("unexpected reply {reply:?}");
        };
        assert!(message.contains(problem), "{message}");
        assert!(scheduler.state().runs.is_empty());
    }
    let texts = vec![waits("b", "'a'"), plain("a")];
    let reply = request(&mut scheduler, Request::Check { texts });
    assert!(matches!(reply, Reply::Batch { ref created, .. } if created.len() == 2));
    assert!(scheduler.state().runs.is_empty());
    assert!(!fixture.home.run("alpha", "a").exists());
    // A later run can wait for one that is already there.
    submit(&mut scheduler, &plain("a"));
    assert!(submit(&mut scheduler, &waits("b", "'a'")));
}

/// Checks that the window of a run opens with its first attempt, not with its approval.
#[test]
fn waiting_runs_keep_their_window() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    start_automatically(&mut scheduler, "alpha");
    let limit = "[[attempt]]\nlimit = true\nresets_at = '2026-12-24T09:00:00Z'\n[[attempt]]";
    let hour = "window_hours = 1\n".to_owned();
    let texts = [
        handoff("first", "alpha", &task("a", "claude", "", limit)),
        chained("next", "'first'", &(hour + &task("a", "claude", "", ""))),
    ];
    submit_all(&mut scheduler, &texts);
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "next", "a"), (TaskStatus::Done, 1));
}

/// Checks that the state before a run is saved when it starts, not when it is submitted.
#[test]
fn snapshot_is_taken_at_the_start() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let code = fixture.path("alpha", "code");
    let text = handoff(
        "night",
        "alpha",
        &("snapshot = ['code']\n".to_owned() + &task("a", "claude", "write = ['code']", "")),
    );
    let refused = submit_all(&mut scheduler, std::slice::from_ref(&text));
    assert!(matches!(refused, Reply::Error { ref message, .. } if message.contains("Git")));
    let git = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        let output = command.arg("-C").arg(&code).args(args).output().unwrap();
        assert!(output.status.success());
    };
    git(&["init", "-q"]);
    let author = [
        "-c",
        "user.name=test",
        "-c",
        "user.email=test@example.com",
        "commit",
    ];
    git(&[&author[..], &["-qm", "first", "--allow-empty"]].concat());
    submit(&mut scheduler, &text);
    fs::write(code.join("later.txt"), "added after the submission").unwrap();
    approve(&mut scheduler, "night");
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 1));
    let before = fixture.home.documents("alpha", "night").join("before");
    assert!(before.join("code-new").join("later.txt").exists());
    let prompt = fs::read_to_string(host::prompt_file(&fixture.attempt("night/a/1"))).unwrap();
    assert!(prompt.contains("# State before this run"), "{prompt}");
}

/// Checks that an upgrade from a version without stopped projects doesn't start waiting work.
#[test]
fn upgrades_stop_projects_with_waiting_work() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let tasks = task("a", "claude", "", "");
    fixture.start(&mut scheduler, "waits", &tasks);
    submit(&mut scheduler, &handoff("new", "beta", &tasks));
    drop(scheduler);
    let old = rusqlite::Connection::open(fixture.home.database()).unwrap();
    old.pragma_update(None, "user_version", 3).unwrap();
    drop(old);

    let mut scheduler = fixture.open();
    let state = scheduler.state();
    assert!(state.projects["alpha"].stopped && !state.projects.contains_key("beta"));
    assert!(scheduler.reserve().unwrap().is_empty());
    let (project, stopped) = ("alpha".to_owned(), false);
    request(&mut scheduler, Request::SetStopped { project, stopped });
    fixture.finish(&mut scheduler);
    assert!(scheduler.state().runs["waits"].is_done());

    // Only the upgrade does that, not every start.
    fixture.start(&mut scheduler, "later", &tasks);
    drop(scheduler);
    assert!(!fixture.open().state().projects["alpha"].stopped);
}

/// Checks that removing a project ends its agents first, and that others don't wait for it later.
#[test]
fn removing_a_project_is_safe() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let tasks = task("a", "claude", "", "");
    fixture.start(&mut scheduler, "first", &tasks);
    let second = format!("after = ['first']\n{tasks}");
    submit(&mut scheduler, &handoff("second", "beta", &second));
    fixture.finish(&mut scheduler);
    let slow = task("a", "claude", "", "[[attempt]]\nseconds = 60");
    fixture.start(&mut scheduler, "slow", &slow);
    scheduler.tick().unwrap();
    let project = "alpha".to_owned();
    let reply = request(&mut scheduler, Request::RemoveProject { project });
    assert!(matches!(reply, Reply::Done { .. }), "{reply:?}");
    assert!(fixture.home.project_file("alpha").exists());

    wait_for(|| {
        scheduler.tick().unwrap();
        !scheduler.state().projects.contains_key("alpha")
    });
    let state = scheduler.state();
    assert!(state.open_attempts().next().is_none());
    assert_eq!(state.runs.keys().collect::<Vec<_>>(), ["second"]);
    assert!(state.runs["second"].after.is_empty());
    assert!(!fixture.home.project_file("alpha").exists());
    assert!(fixture.path("alpha", "code").exists());
}

/// Checks that all agents can be ended at once, and that their work goes on after the next start.
#[test]
fn stopped_agents_go_on_later() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let slow = "[[attempt]]\nseconds = 60\n[[attempt]]";
    fixture.start(&mut scheduler, "night", &task("a", "claude", "", slow));
    scheduler.tick().unwrap();
    request(&mut scheduler, Request::Shutdown);
    fixture.settle(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Pending, 1));
    let note = find(&scheduler, "night", "a").resume_note.clone().unwrap();
    assert!(note.contains("together with ettin"), "{note}");
    scheduler.tick().unwrap();
    assert!(scheduler.state().open_attempts().next().is_none());
    drop(scheduler);

    let mut scheduler = fixture.open();
    fixture.finish(&mut scheduler);
    assert_eq!(progress(&scheduler, "night", "a"), (TaskStatus::Done, 2));
    assert_eq!(find(&scheduler, "night", "a").repairs, 0);
}

/// Checks that parallel runs share the agent and the folder with others, while the rest takes turns.
#[test]
fn parallel_runs_do_not_wait() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let fields = "write = ['code']\nmachine = 'heavy'";
    let work = task("a", "claude", fields, "");
    fixture.start(&mut scheduler, "first", &work);
    fixture.start(&mut scheduler, "queued", &work);
    let next_to = format!("parallel = true\n{work}");
    fixture.start(&mut scheduler, "next-to", &next_to);
    let started = scheduler.reserve().unwrap();
    assert_eq!(started, ["first/a/1", "next-to/a/1"]);
    let parallel = Request::SetParallel {
        run: "queued".to_owned(),
        parallel: true,
    };
    let reply = request(&mut scheduler, parallel);
    assert!(matches!(reply, Reply::Done { .. }), "{reply:?}");
    assert_eq!(scheduler.reserve().unwrap(), ["queued/a/1"]);
    // What needs the machine for itself gets it anyway.
    let quiet = task("a", "codex", "read = ['docs']\nmachine = 'quiet'", "");
    let quiet = format!("parallel = true\n{quiet}");
    fixture.start(&mut scheduler, "measure", &quiet);
    assert!(scheduler.reserve().unwrap().is_empty());
    for id in ["first/a/1", "next-to/a/1", "queued/a/1"] {
        scheduler.launch(id).unwrap();
    }
    fixture.finish(&mut scheduler);
    fixture.finish(&mut scheduler);
    assert!(scheduler.state().runs.values().all(|run| run.is_done()));
}

/// Checks that the edits of a parallel run don't spoil the evidence of another one.
#[test]
fn parallel_edits_are_nobody_elses_fault() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let gate = fixture.path("alpha", "gate");
    let look = fixture.path("alpha", "look");
    let script = format!(
        "[[attempt]]\ncheck = ['build']\nwait_for = '{}'",
        gate.display()
    );
    let fields = "write = ['code']\nchecks = ['build']";
    let work = task("a", "claude", fields, &script);
    let script = format!("[[attempt]]\nwait_for = '{}'", look.display());
    let fields = "read = ['code']\ndepends_on = ['a']";
    let review = task("review", "codex", fields, &script);
    fixture.start(&mut scheduler, "work", &(work + &review));
    wait_for(|| {
        scheduler.tick().unwrap();
        let folder = fixture.attempt("work/a/1");
        ettin::evidence::records(&folder).is_ok_and(|records| records.len() == 1)
    });
    let meddle = |scheduler: &mut Scheduler, run: &str| {
        let script = format!("[[attempt]]\nedit = ['{run}.txt']");
        let work = task("a", "claude", "write = ['code']", &script);
        fixture.start(scheduler, run, &format!("parallel = true\n{work}"));
    };
    let has_ended = |scheduler: &mut Scheduler, run: &str| {
        wait_for(|| {
            scheduler.tick().unwrap();
            scheduler.state().runs[run].is_done()
        });
    };
    // Runs only count as working next to each other if some time passes.
    fixture.clock.advance_to(time("2026-12-24T01:01:00Z"));
    meddle(&mut scheduler, "second");
    has_ended(&mut scheduler, "second");
    fixture.clock.advance_to(time("2026-12-24T01:02:00Z"));
    fs::write(gate, "").unwrap();
    wait_for(|| {
        scheduler.tick().unwrap();
        progress(&scheduler, "work", "review").0 == TaskStatus::Active
    });
    assert_eq!(progress(&scheduler, "work", "a"), (TaskStatus::Done, 1));
    fixture.clock.advance_to(time("2026-12-24T01:03:00Z"));
    meddle(&mut scheduler, "third");
    has_ended(&mut scheduler, "third");
    fs::write(look, "").unwrap();
    fixture.settle(&mut scheduler);
    assert_eq!(
        progress(&scheduler, "work", "review"),
        (TaskStatus::Done, 1)
    );
}

/// Checks that a check waits while another one uses the same folder.
#[test]
fn checks_in_one_folder_take_turns() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let script = |file: &Path| {
        let file = file.display();
        format!("[[attempt]]\nwait_for = '{file}'\n[[attempt]]\ncheck = ['build']")
    };
    let fields = "write = ['code']\nchecks = ['build']";
    let gate = fixture.path("alpha", "gate");
    // The first attempt runs no check, so it only shows which file has to be locked.
    let work = task("a", "claude", fields, &script(&gate));
    fixture.start(&mut scheduler, "work", &work);
    scheduler.tick().unwrap();
    let launch = host::launch_file(&fixture.attempt("work/a/1"));
    let launch: host::Launch = ettin::files::read_json(&launch).unwrap().unwrap();
    let [lock] = launch.check_locks["build"].as_slice() else {
        panic!("only the folder has to be locked");
    };
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    let lock = fs::File::create(lock).unwrap();
    lock.lock().unwrap();
    fs::write(gate, "").unwrap();
    wait_for(|| {
        scheduler.tick().unwrap();
        fixture.attempt("work/a/2").join("requests").exists()
    });
    thread::sleep(Duration::from_millis(500));
    scheduler.tick().unwrap();
    assert_eq!(progress(&scheduler, "work", "a"), (TaskStatus::Active, 2));
    drop(lock);
    fixture.settle(&mut scheduler);
    assert_eq!(progress(&scheduler, "work", "a"), (TaskStatus::Done, 2));
}

/// Checks that sessions that reach the same usage limit together count as one time.
#[test]
fn one_limit_counts_once() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let limited = task("a", "claude", "", "[[attempt]]\nlimit = true\n[[attempt]]");
    let limited = format!("parallel = true\n{limited}");
    for run in ["one", "two", "three"] {
        fixture.start(&mut scheduler, run, &limited);
    }
    fixture.settle(&mut scheduler);
    assert_eq!(scheduler.state().attempts.len(), 3);
    assert_eq!(scheduler.state().providers["claude"].quota_strikes, 1);
    fixture.finish(&mut scheduler);
    assert!(scheduler.state().runs.values().all(|run| run.is_done()));
}
