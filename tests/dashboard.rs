//! The dashboard, clicked through without a window, next to the real command line.
//!
//! Set `ETTIN_SCREENSHOTS` to a folder to keep pictures of what the tests see.

mod common;

use common::{Fixture, PATIENCE, client, handoff, submit, task};
use eframe::egui;
use eframe::egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use ettin::config::AdapterKind;
use ettin::dashboard::{Dashboard, Programs, WindowCall};
use ettin::desktop::Desktop;
use ettin::ipc;
use ettin::model::{RunControl, State};
use ettin::store::Store;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Runs the scheduler of `fixture` on a thread until it is drained.
///
/// The pipe trusts this test program in place of the dashboard, since the window runs inside it.
fn serve(fixture: &Fixture) -> JoinHandle<()> {
    let mut scheduler = fixture.open();
    let calls = ipc::listen(&fixture.home, std::env::current_exe().unwrap()).unwrap();
    thread::spawn(move || scheduler.run(&calls).unwrap())
}

/// Opens the dashboard of `fixture`.
fn open(fixture: &Fixture) -> Harness<'static, Dashboard> {
    open_with(fixture, None)
}

/// Opens the dashboard of `fixture`, which may change the places in `desktop`.
fn open_with(fixture: &Fixture, desktop: Option<Desktop>) -> Harness<'static, Dashboard> {
    let (home, clock) = (fixture.home.clone(), fixture.clock.clone());
    let programs = Programs {
        ettin: PathBuf::from(env!("CARGO_BIN_EXE_ettin")),
        installation: None,
        desktop,
        search: |_| Some(env!("CARGO_BIN_EXE_ettin-fake-agent").into()),
    };
    let size = egui::vec2(1280.0, 760.0);
    let builder = Harness::builder().with_size(size).wgpu();
    builder.build_eframe(move |creation| Dashboard::new(&creation.egui_ctx, home, programs, clock))
}

/// Draws the window again and again until `text` is part of it.
fn wait_for_text(harness: &mut Harness<'_, Dashboard>, text: &str) {
    let started = Instant::now();
    while harness.query_all_by_label_contains(text).next().is_none() {
        assert!(started.elapsed() < PATIENCE, "'{text}' never appeared");
        thread::sleep(Duration::from_millis(20));
        harness.step();
    }
    harness.run_steps(2);
}

/// Clicks the first element that is called exactly `label`.
fn click(harness: &mut Harness<'_, Dashboard>, label: &str) {
    wait_for_text(harness, label);
    harness.query_all_by_label(label).next().unwrap().click();
    harness.run_steps(3);
}

/// Clicks the checkbox of the second project, `beta`.
fn choose_automatic(harness: &mut Harness<'_, Dashboard>) {
    let label = "Start runs automatically";
    wait_for_text(harness, label);
    harness.query_all_by_label(label).nth(1).unwrap().click();
    harness.run_steps(3);
}

/// Saves a picture if a folder for them is set.
fn picture(harness: &mut Harness<'_, Dashboard>, name: &str) {
    if let Some(folder) = std::env::var_os("ETTIN_SCREENSHOTS") {
        let image = harness.render().unwrap();
        image
            .save(Path::new(&folder).join(format!("{name}.png")))
            .unwrap();
    }
}

/// Reads the saved state, as any other program could.
fn saved(fixture: &Fixture) -> State {
    Store::open_read_only(&fixture.home.database())
        .unwrap()
        .load()
        .unwrap()
}

/// Checks one run that is submitted by command, approved in the window and controlled from both.
#[test]
fn both_clients_share_a_run() {
    let fixture = Fixture::new();
    let gate = fixture.path("alpha", "gate");
    let slow = format!(
        "[[attempt]]\ncheck = ['build']\nwait_for = '{}'",
        gate.display()
    );
    let tasks = task(
        "build",
        "claude",
        "write = ['code']\nchecks = ['build']\nmachine = 'heavy'\ncriteria = ['loads-old-files']\nmodel = 'opus'\neffort = 'high'",
        &slow,
    ) + &task(
        "review",
        "codex",
        "depends_on = ['build']\nreviews = 'build'\nread = ['code']",
        "",
    );
    let file = fixture.path("alpha", "handoff.toml");
    fs::write(&file, handoff("night", "alpha", &tasks)).unwrap();
    let file = file.to_str().unwrap();
    let server = serve(&fixture);
    assert!(
        client(&fixture, &["submit", file, "--by", "codex"])
            .1
            .starts_with("Submitted")
    );
    assert!(
        client(&fixture, &["submit", file, "--by", "codex"])
            .1
            .starts_with("Already submitted")
    );

    let mut window = open(&fixture);
    wait_for_text(&mut window, "Scheduler is running");
    wait_for_text(&mut window, "waiting for approval");
    assert_eq!(saved(&fixture).runs.len(), 1);

    // Looking at the plan and closing it again must not approve anything.
    click(&mut window, "Review and approve");
    wait_for_text(&mut window, "May edit");
    picture(&mut window, "approval");
    click(&mut window, "Cancel");
    assert!(
        saved(&fixture).attempts.is_empty() && saved(&fixture).runs["night"].approved_at.is_none()
    );
    click(&mut window, "Review and approve");
    // The handoff fixes the model of the first task and leaves the other one open.
    wait_for_text(&mut window, "set by the handoff");
    let field = |window: &mut Harness<'_, Dashboard>, change: fn(&egui_kittest::Node<'_>)| {
        change(&window.get_by_role_and_label(Role::TextInput, "Model"));
        window.run_steps(2);
    };
    field(&mut window, |field| field.focus());
    field(&mut window, |field| field.type_text("special-model"));
    window.run_steps(3);
    picture(&mut window, "models");
    click(&mut window, "Approve and start");
    wait_for_text(&mut window, "Run 'night' is approved.");
    wait_for_text(&mut window, "working on night/build/1");

    let models = ["build", "review"].map(|task| {
        let task = saved(&fixture).runs["night"].task(task).unwrap().clone();
        task.choice.to_string()
    });
    assert_eq!(models, ["opus, high effort", "special-model"]);

    // The work goes on without the window, and a new one finds it again.
    drop(window);
    let mut window = open(&fixture);
    wait_for_text(&mut window, "working on night/build/1");
    click(&mut window, "build");
    wait_for_text(&mut window, "build passed");
    picture(&mut window, "running");

    // A pause from the command line shows up here, and this window can end it.
    assert_eq!(client(&fixture, &["pause", "night"]).0, 0);
    wait_for_text(&mut window, "the run is paused");
    fs::write(gate, "").unwrap();
    wait_for_text(&mut window, "1 of 2 done");
    assert_eq!(
        saved(&fixture).runs["night"]
            .task("review")
            .unwrap()
            .attempts,
        0
    );
    click(&mut window, "Resume");
    wait_for_text(&mut window, "2 of 2 done");
    assert!(
        client(&fixture, &["report", "night"])
            .1
            .contains("2 of 2 tasks done")
    );

    click(&mut window, "Report");
    wait_for_text(&mut window, "2 of 2 tasks done");
    click(&mut window, "Stop after current work");
    server.join().unwrap();
    wait_for_text(&mut window, "Scheduler is off");
}

/// Checks that failures explain themselves and can be retried, and that providers can be resumed.
#[test]
fn problems_are_visible() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let finding = "[[attempt]]\nstatus = 'blocked'\nfailure = 'decision'\nsummary = 'Two licenses would work.'\nfindings = [{ severity = 'minor', kind = 'technical', description = 'A typo is left in the header.' }]\n[[attempt]]";
    let tasks = task("choose", "claude", "", finding)
        + &task(
            "import",
            "codex",
            "write = ['code']\nchecks = ['build']",
            "[[attempt]]\ncheck = ['build']\nedit_after = ['asset.bin']",
        )
        + &task(
            "apply",
            "claude",
            "depends_on = ['choose']",
            "[[attempt]]\nsigned_out = true\n[[attempt]]",
        )
        + &task("polish", "codex", "", "");
    fixture.start(&mut scheduler, "night", &tasks);
    submit(
        &mut scheduler,
        &handoff("next", "beta", &task("a", "claude", "", "")),
    );
    fixture.finish(&mut scheduler);
    drop(scheduler);

    // Everything can be read while no scheduler is running, but not changed.
    let mut window = open(&fixture);
    wait_for_text(&mut window, "Scheduler is off");
    click(&mut window, "night");
    click(&mut window, "import");
    wait_for_text(&mut window, "Files changed after the last check 'build'.");
    picture(&mut window, "problem");
    click(&mut window, "Retry this task");
    assert_eq!(
        saved(&fixture).runs["night"]
            .task("import")
            .unwrap()
            .retries,
        0
    );

    let server = serve(&fixture);
    wait_for_text(&mut window, "Scheduler is running");
    click(&mut window, "choose");
    wait_for_text(&mut window, "Minor: A typo is left in the header.");
    click(&mut window, "Retry this task");
    wait_for_text(&mut window, "claude needs attention");
    picture(&mut window, "halted");
    click(&mut window, "Resume claude");
    wait_for_text(&mut window, "3 of 4 done");
    click(&mut window, "Report");
    wait_for_text(&mut window, "3 of 4 tasks done");
    picture(&mut window, "report");
    click(&mut window, "Stop after current work");
    server.join().unwrap();
}

/// Checks that a person can answer an agent, take work as it is and cancel a run.
#[test]
fn people_can_decide() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let blocked =
        "[[attempt]]\nstatus = 'blocked'\nfailure = 'decision'\nsummary = 'MIT or GPL?'\n";
    let tasks = task("choose", "claude", "", &format!("{blocked}[[attempt]]"))
        + &task("draw", "codex", "", blocked)
        + &task("ship", "claude", "depends_on = ['draw']", "");
    fixture.start(&mut scheduler, "night", &tasks);
    fixture.finish(&mut scheduler);
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_for_text(&mut window, "Scheduler is running");
    click(&mut window, "choose");
    wait_for_text(&mut window, "Your answer or instructions");
    let label = "Your answer or instructions for the next try";
    let role = Role::MultilineTextInput;
    window.get_by_role_and_label(role, label).focus();
    window.run_steps(2);
    window
        .get_by_role_and_label(role, label)
        .type_text("Take MIT.");
    window.run_steps(3);
    picture(&mut window, "answer");
    click(&mut window, "Retry this task");
    wait_for_text(&mut window, "1 of 3 done");
    let night = &saved(&fixture).runs["night"];
    let directions = &night.task("choose").unwrap().directions;
    assert_eq!(directions, &["The owner decided: Take MIT."]);

    click(&mut window, "draw");
    click(&mut window, "Accept as it is");
    wait_for_text(&mut window, "3 of 3 done");

    let gate = fixture.path("alpha", "gate");
    let slow = format!("[[attempt]]\nwait_for = '{}'", gate.display());
    let file = fixture.path("alpha", "handoff.toml");
    let text = handoff("long", "alpha", &task("wait", "claude", "", &slow));
    fs::write(&file, text).unwrap();
    client(&fixture, &["submit", file.to_str().unwrap()]);
    click(&mut window, "long");
    click(&mut window, "Review and approve");
    click(&mut window, "Approve and start");
    wait_for_text(&mut window, "working on long/wait/1");
    click(&mut window, "Cancel run");
    click(&mut window, "Keep it");
    assert_eq!(saved(&fixture).runs["long"].control, RunControl::Active);
    click(&mut window, "Cancel run");
    click(&mut window, "Cancel it for good");
    wait_for_text(&mut window, "because the run was cancelled");
    picture(&mut window, "cancelled");
    click(&mut window, "Stop after current work");
    server.join().unwrap();
}

/// Checks the first start, before anything exists.
#[test]
fn empty_installation() {
    let fixture = Fixture::new();
    let mut window = open(&fixture);
    wait_for_text(&mut window, "Scheduler is off");
    wait_for_text(&mut window, "No runs yet");
    picture(&mut window, "empty");
}

/// Checks the first start without any settings, up to the first project.
#[test]
fn first_start_writes_the_settings() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.home.settings_file()).unwrap();
    // Without a program the scheduler can't start, so nothing outlives the test.
    let (home, clock) = (fixture.home.clone(), fixture.clock.clone());
    let programs = Programs {
        ettin: fixture.path("alpha", "missing.exe"),
        installation: None,
        desktop: None,
        search: |kind| {
            let agent = env!("CARGO_BIN_EXE_ettin-fake-agent").into();
            (kind == AdapterKind::Claude).then_some(agent)
        },
    };
    let size = egui::vec2(1280.0, 760.0);
    let builder = Harness::builder().with_size(size).wgpu();
    let mut window = builder
        .build_eframe(move |creation| Dashboard::new(&creation.egui_ctx, home, programs, clock));
    wait_for_text(&mut window, "Welcome to ettin");
    wait_for_text(&mut window, "ready, signed in with a subscription");
    wait_for_text(&mut window, "not found on this computer");
    picture(&mut window, "setup");
    click(&mut window, "Save and start");
    wait_for_text(&mut window, "The settings are saved");
    wait_for_text(&mut window, "No runs yet");
    let settings = fixture.home.settings().unwrap();
    assert_eq!(settings.providers.keys().collect::<Vec<_>>(), ["claude"]);

    let folder = fixture.path("beta", "code");
    click(&mut window, "Add project");
    wait_for_text(&mut window, "Name in handoffs");
    window.get_by_label("Folder").focus();
    window.run_steps(2);
    window
        .get_by_label("Folder")
        .type_text(&folder.display().to_string());
    window.run_steps(3);
    picture(&mut window, "project");
    click(&mut window, "Add");
    wait_for_text(&mut window, "Handoffs can use the project 'code' now.");
    let project = fixture.home.project("code").unwrap();
    assert_eq!(project.workspaces["code"], folder);
}

/// Checks every setting, and that closing the window follows them.
#[test]
fn settings_can_be_switched() {
    let fixture = Fixture::new();
    let profile = fixture.path("alpha", "profile");
    let claude = profile.join(".claude");
    fs::create_dir_all(&claude).unwrap();
    let skill = claude.join("skills").join("ettin").join("SKILL.md");
    let key = format!(r"Software\ettin-test-window-{}", std::process::id());
    let desktop = Desktop::new(&key, &profile, Path::new(r"C:\Test\app"));
    let server = serve(&fixture);
    let mut window = open_with(&fixture, Some(desktop.clone()));
    wait_for_text(&mut window, "Scheduler is running");
    common::wait_for(|| skill.exists());

    click(&mut window, "Settings");
    wait_for_text(&mut window, "Keep in tray when closed");
    picture(&mut window, "settings");
    click(&mut window, "Start with Windows");
    common::wait_for(|| desktop.starts_with_windows());
    window.run_steps(3);
    click(&mut window, "Tell agents about ettin");
    common::wait_for(|| !skill.exists());
    click(&mut window, "Keep in tray when closed");
    common::wait_for(|| fixture.home.preferences().unwrap().keep_in_tray);
    let saved_choices = fixture.home.preferences().unwrap();
    assert!(!saved_choices.introduce_to_agents && saved_choices.keep_awake);
    let automatic = |name: &str| {
        let projects = saved(&fixture).projects;
        projects.get(name).is_some_and(|project| project.automatic)
    };
    click(&mut window, "Close");
    choose_automatic(&mut window);
    common::wait_for(|| automatic("beta"));
    assert!(!automatic("alpha"));
    wait_for_text(&mut window, "start by themselves from now on");

    // A run of that project needs nobody.
    let file = fixture.path("beta", "handoff.toml");
    fs::write(
        &file,
        handoff("alone", "beta", &task("a", "claude", "", "")),
    )
    .unwrap();
    assert_eq!(client(&fixture, &["submit", file.to_str().unwrap()]).0, 0);
    wait_for_text(&mut window, "1 of 1 done");
    wait_for_text(&mut window, "approved automatically");
    picture(&mut window, "automatic");

    assert!(window.state().wants_tray());
    window.state().caller().call(WindowCall::Quit);
    click(&mut window, "Stop after current work");
    server.join().unwrap();
    desktop.start_with_windows(false).unwrap();
    ettin::process::delete_registry_key(&key).unwrap();
}

/// Checks that every project is listed before it has runs, and that its choice can be taken back.
#[test]
fn automatic_start_can_be_taken_back() {
    let fixture = Fixture::new();
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_for_text(&mut window, "Scheduler is running");
    let automatic = || {
        let projects = saved(&fixture).projects;
        projects
            .get("beta")
            .is_some_and(|project| project.automatic)
    };
    for wanted in [true, false, true, false] {
        choose_automatic(&mut window);
        common::wait_for(|| automatic() == wanted);
        // The message and the text at the project have to agree with what was saved.
        let (news, shown) = if wanted {
            ("start by themselves from now on", 1)
        } else {
            ("wait for your approval from now on", 0)
        };
        wait_for_text(&mut window, news);
        let texts = window.query_all_by_label("New runs start without you");
        assert_eq!(texts.count(), shown);
        picture(&mut window, news);
    }
    click(&mut window, "Stop after current work");
    server.join().unwrap();
}
