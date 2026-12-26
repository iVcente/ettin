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
use ettin::model::{RunControl, State, TaskStatus};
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

/// Returns whether `text` is part of the window, or below the name of something on the timeline.
fn shows(harness: &Harness<'_, Dashboard>, text: &str) -> bool {
    let says = |node: &egui_kittest::kittest::AccessKitNode<'_>| {
        node.description().is_some_and(|below| below.contains(text))
    };
    let below = harness.query_all(egui_kittest::kittest::By::new().predicate(says));
    harness.query_all_by_label_contains(text).next().is_some() || below.count() > 0
}

/// Draws the window again and again until `text` is part of it.
#[track_caller]
fn wait_for_text(harness: &mut Harness<'_, Dashboard>, text: &str) {
    let started = Instant::now();
    while !shows(harness, text) {
        if started.elapsed() > PATIENCE {
            give_up(harness, &format!("'{text}' never appeared"));
        }
        thread::sleep(Duration::from_millis(20));
        harness.step();
    }
    harness.run_steps(2);
}

/// Ends the test because of `problem`, with a picture of the window.
#[track_caller]
fn give_up(harness: &mut Harness<'_, Dashboard>, problem: &str) -> ! {
    let test = thread::current().name().unwrap_or_default().to_owned();
    picture(harness, &format!("missing-{test}"));
    panic!("{problem}");
}

/// Clicks the first element that is called exactly `label`.
#[track_caller]
fn click(harness: &mut Harness<'_, Dashboard>, label: &str) {
    wait_for_text(harness, label);
    // What is below the edge of the window can't be clicked before it is scrolled there.
    let node = harness.query_all_by_label(label).next().unwrap();
    node.scroll_to_me();
    harness.run_steps(3);
    harness.query_all_by_label(label).next().unwrap().click();
    harness.run_steps(3);
}

/// Picks `choice` in the menu of `project`.
fn menu(harness: &mut Harness<'_, Dashboard>, project: &str, choice: &str) {
    let row = harness.get_by_role_and_label(Role::Button, project);
    row.click_secondary();
    harness.run_steps(3);
    picture(harness, "menu");
    click(harness, choice);
}

/// Picks `choice` in the list called `label`.
#[track_caller]
fn pick(harness: &mut Harness<'_, Dashboard>, label: &str, choice: &str) {
    // The models only appear once the agent program told which ones there are.
    let started = Instant::now();
    while harness
        .query_by_role_and_label(Role::ComboBox, label)
        .is_none()
    {
        if started.elapsed() > PATIENCE {
            give_up(harness, &format!("the list '{label}' never appeared"));
        }
        thread::sleep(Duration::from_millis(20));
        harness.step();
    }
    let list = harness.get_by_role_and_label(Role::ComboBox, label);
    list.scroll_to_me();
    harness.run_steps(3);
    harness.get_by_role_and_label(Role::ComboBox, label).click();
    harness.run_steps(3);
    picture(harness, "list");
    click(harness, choice);
}

/// Clicks the checkbox in the settings of the open project.
fn choose_automatic(harness: &mut Harness<'_, Dashboard>) {
    click(harness, "Start new handoffs without asking");
}

/// Draws the window until it no longer says that ettin is turned off.
fn wait_until_online(harness: &mut Harness<'_, Dashboard>) {
    let started = Instant::now();
    let text = "ettin is turned off";
    while harness.query_all_by_label_contains(text).next().is_some() {
        assert!(started.elapsed() < PATIENCE, "the scheduler never answered");
        thread::sleep(Duration::from_millis(20));
        harness.step();
    }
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

/// Returns a handoff with a name of its own.
fn named(run: &str, title: &str, tasks: &str) -> String {
    handoff(run, "alpha", tasks).replace("Simulated night", title)
}

/// Types `text` into the field called `label`.
#[track_caller]
fn type_into(harness: &mut Harness<'_, Dashboard>, role: Role, label: &str, text: &str) {
    harness.get_by_role_and_label(role, label).focus();
    harness.run_steps(2);
    harness.get_by_role_and_label(role, label).type_text(text);
    harness.run_steps(3);
}

/// Draws the window until the saved state fits `condition` and the window shows it.
#[track_caller]
fn wait_for_state(
    harness: &mut Harness<'_, Dashboard>,
    fixture: &Fixture,
    condition: impl Fn(&State) -> bool,
) {
    let started = Instant::now();
    // A click on what the window still shows from before could hit something else.
    while !condition(&saved(fixture)) || !condition(harness.state().shown_state()) {
        if started.elapsed() > PATIENCE {
            give_up(harness, "the state never fit");
        }
        thread::sleep(Duration::from_millis(20));
        harness.step();
    }
    harness.run_steps(2);
}

/// Drags the clip called `title` on the timeline by the given distance.
fn drag(harness: &mut Harness<'_, Dashboard>, title: &str, x: f32, y: f32) {
    let end = lift(harness, title, x, y);
    harness.drop_at(end);
    harness.run_steps(3);
}

/// Begins to drag the clip like drag(), and returns where the pointer still holds it.
fn lift(harness: &mut Harness<'_, Dashboard>, title: &str, x: f32, y: f32) -> egui::Pos2 {
    let button = harness.get_by_role_and_label(Role::Button, title);
    let start = button.rect().center();
    let end = start + egui::vec2(x, y);
    harness.drag_at(start);
    harness.run_steps(1);
    for step in 1..=4_u8 {
        harness.hover_at(start + (end - start) * f32::from(step) / 4.0);
        harness.run_steps(1);
    }
    end
}

/// Lets the scheduler end, so that its thread can be joined.
fn stop(harness: &mut Harness<'_, Dashboard>, server: JoinHandle<()>) {
    click(harness, "Settings");
    click(harness, "Turn ettin off");
    common::wait_for(|| server.is_finished());
    server.join().unwrap();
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
        "depends_on = ['build']\nread = ['code']",
        "",
    );
    let file = fixture.path("alpha", "handoff.toml");
    fs::write(&file, handoff("night", "alpha", &tasks)).unwrap();
    let file = file.to_str().unwrap();
    let server = serve(&fixture);
    let submitted = client(&fixture, &["submit", file, "--by", "codex"]).1;
    assert!(submitted.starts_with("Submitted"));
    let again = client(&fixture, &["submit", file, "--by", "codex"]).1;
    assert!(again.starts_with("Already submitted"));

    let mut window = open(&fixture);
    wait_for_text(&mut window, "Can \u{201c}Simulated night\u{201d} start?");
    wait_for_text(&mut window, "1 wants to start");
    assert_eq!(saved(&fixture).runs.len(), 1);

    // Looking at the plan must not approve anything.
    click(&mut window, "Read the plan");
    wait_for_text(&mut window, "May edit");
    // The handoff fixes the model of the first task and leaves the other one open.
    wait_for_text(&mut window, "set by the handoff");
    assert!(
        saved(&fixture).attempts.is_empty() && saved(&fixture).runs["night"].approved_at.is_none()
    );
    pick(&mut window, "Model", "small");
    picture(&mut window, "approval");
    click(&mut window, "Start it");
    wait_for_text(&mut window, "step 1 of 2");
    let models = ["build", "review"].map(|task| {
        let task = saved(&fixture).runs["night"].task(task).unwrap().clone();
        task.choice.to_string()
    });
    assert_eq!(models, ["opus, high effort", "small"]);

    // The work goes on without the window, and a new one finds it again.
    drop(window);
    let mut window = open(&fixture);
    wait_for_text(&mut window, "1 working");
    picture(&mut window, "running");
    click(&mut window, "Simulated night");
    wait_for_text(&mut window, "Passed");
    picture(&mut window, "handoff");

    // A pause from the command line shows up here, and this window can end it.
    assert_eq!(client(&fixture, &["pause", "night"]).0, 0);
    wait_for_text(&mut window, "On hold");
    fs::write(gate, "").unwrap();
    wait_for_state(&mut window, &fixture, |state| {
        state.runs["night"].task("build").unwrap().status == TaskStatus::Done
    });
    let review = |state: &State| state.runs["night"].task("review").unwrap().clone();
    assert_eq!(review(&saved(&fixture)).attempts, 0);
    click(&mut window, "Continue");
    wait_for_state(&mut window, &fixture, |state| state.runs["night"].is_done());
    let report = client(&fixture, &["report", "night"]).1;
    assert!(report.contains("2 of 2 tasks done"));
    click(&mut window, "Close");
    wait_for_text(&mut window, "Nothing to do");
    picture(&mut window, "finished");
    stop(&mut window, server);
    wait_for_text(&mut window, "ettin is turned off");
}

/// Checks that failures explain themselves and can be retried, and that providers can be resumed.
#[test]
fn problems_are_visible() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let blind = "[[attempt]]\ncheck = ['build']\nedit_after = ['asset.bin']";
    let fields = "write = ['code']\nchecks = ['build']";
    fixture.start(
        &mut scheduler,
        "import",
        &task("import", "codex", fields, blind),
    );
    let signed_out = "[[attempt]]\nsigned_out = true\n[[attempt]]";
    fixture.start(
        &mut scheduler,
        "apply",
        &task("apply", "claude", "", signed_out),
    );
    submit(
        &mut scheduler,
        &handoff("next", "beta", &task("a", "claude", "", "")),
    );
    fixture.finish(&mut scheduler);
    drop(scheduler);

    // Everything can be read while no scheduler is running, but not changed.
    let mut window = open(&fixture);
    wait_for_text(&mut window, "ettin is turned off");
    wait_for_text(&mut window, "Files changed after the last check 'build'.");
    wait_for_text(&mut window, "1 of 2");
    picture(&mut window, "problem");
    click(&mut window, "Try again");
    let retries = |state: &State| state.runs["import"].tasks[0].retries;
    assert_eq!(retries(&saved(&fixture)), 0);

    let server = serve(&fixture);
    common::wait_for(|| client(&fixture, &["status"]).0 == 0);
    // The page moves up when the bar about it goes away.
    wait_until_online(&mut window);
    wait_for_text(&mut window, "1 of 2");
    click(&mut window, "Next");
    wait_for_text(&mut window, "Claude can't work right now.");
    picture(&mut window, "halted");
    click(&mut window, "Try again");
    wait_for_state(&mut window, &fixture, |state| state.runs["apply"].is_done());
    wait_for_text(&mut window, "Codex could not finish");
    click(&mut window, "Let Claude finish it");
    wait_for_state(&mut window, &fixture, |state| retries(state) == 1);
    assert_eq!(
        saved(&fixture).runs["import"].tasks[0].spec.provider,
        "claude"
    );
    click(&mut window, "beta");
    wait_for_text(&mut window, "start?");
    stop(&mut window, server);
}

/// Checks that a person can answer an agent, take work as it is and cancel a run.
#[test]
fn people_can_decide() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let blocked =
        "[[attempt]]\nstatus = 'blocked'\nfailure = 'decision'\nsummary = 'MIT or GPL?'\n";
    let choose = task("choose", "claude", "", &format!("{blocked}[[attempt]]"));
    submit(&mut scheduler, &named("license", "Add a license", &choose));
    common::approve(&mut scheduler, "license");
    fixture.finish(&mut scheduler);
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_for_text(&mut window, "MIT or GPL?");
    wait_for_text(&mut window, "Asks you");
    type_into(
        &mut window,
        Role::MultilineTextInput,
        "Your answer",
        "Take MIT.",
    );
    picture(&mut window, "question");
    wait_until_online(&mut window);
    click(&mut window, "Send");
    wait_for_state(&mut window, &fixture, |state| {
        state.runs["license"].is_done()
    });
    let directions = saved(&fixture).runs["license"].tasks[0].directions.clone();
    assert_eq!(directions, ["The owner decided: Take MIT."]);

    let file = fixture.path("alpha", "handoff.toml");
    let add = |window: &mut Harness<'_, Dashboard>, text: String| {
        fs::write(&file, text).unwrap();
        assert_eq!(client(&fixture, &["submit", file.to_str().unwrap()]).0, 0);
        click(window, "Start it");
    };
    let draw = task("draw", "codex", "", blocked);
    add(&mut window, named("draw", "Draw a logo", &draw));
    click(&mut window, "Accept as it is");
    wait_for_state(&mut window, &fixture, |state| {
        state
            .runs
            .get("draw")
            .is_some_and(ettin::model::Run::is_done)
    });

    let gate = fixture.path("alpha", "gate");
    let slow = format!("[[attempt]]\nwait_for = '{}'", gate.display());
    add(
        &mut window,
        named("long", "Long work", &task("wait", "claude", "", &slow)),
    );
    wait_for_text(&mut window, "1 working");
    click(&mut window, "Long work");
    click(&mut window, "Cancel this handoff");
    picture(&mut window, "cancelling");
    click(&mut window, "Keep it");
    assert_eq!(saved(&fixture).runs["long"].control, RunControl::Active);
    click(&mut window, "Cancel this handoff");
    click(&mut window, "Cancel it for good");
    wait_for_text(&mut window, "because the run was cancelled");
    stop(&mut window, server);
}

/// Checks that a person can go on with another agent when one is out of credit.
#[test]
fn credit_can_run_out() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let limit = "[[attempt]]\nlimit = true\nresets_at = '2026-12-24T03:00:00Z'\n[[attempt]]";
    for (run, title) in [
        ("guide", "Write the usage guide"),
        ("icons", "Draw new icons"),
    ] {
        submit(
            &mut scheduler,
            &named(run, title, &task("a", "claude", "", limit)),
        );
        common::approve(&mut scheduler, run);
    }
    fixture.settle(&mut scheduler);
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_for_text(&mut window, "Claude is out of credit until");
    wait_for_text(&mut window, "stopped halfway, 1 more wait");
    click(&mut window, "Don't continue by itself");
    wait_for_text(&mut window, "On hold");
    let runs = saved(&fixture).runs;
    assert!(runs.values().all(|run| run.control == RunControl::Paused));
    click(&mut window, "Write the usage guide");
    click(&mut window, "Continue");
    wait_for_text(&mut window, "Claude is out of credit until");
    picture(&mut window, "credit");
    click(&mut window, "Let Codex finish it");
    wait_for_state(&mut window, &fixture, |state| {
        state.runs.values().filter(|run| run.is_done()).count() == 1
    });
    stop(&mut window, server);
}

/// Checks the form with every choice, picking on the timeline, changing and dragging.
#[test]
fn people_can_add_and_move_handoffs() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let gate = fixture.path("alpha", "gate");
    let slow = format!("[[attempt]]\nwait_for = '{}'", gate.display());
    let slow = task("a", "claude", "write = ['code']", &slow);
    submit(
        &mut scheduler,
        &named("guide", "Write the usage guide", &slow),
    );
    common::approve(&mut scheduler, "guide");
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_until_online(&mut window);
    wait_for_text(&mut window, "1 working");
    let add = |window: &mut Harness<'_, Dashboard>, title: &str, brief: &str| {
        click(window, "Add a handoff");
        type_into(window, Role::TextInput, "Name", title);
        type_into(window, Role::MultilineTextInput, "Description", brief);
        wait_for_text(window, "It needs a model.");
        pick(window, "Model", "small");
        wait_for_text(window, "It needs an effort.");
        pick(window, "Effort", "low");
    };

    let script = "```script\n[[attempt]]\ncheck = ['build']\n```\n\n";
    let shorten = format!("{script}Half as long.");
    add(&mut window, "Shorten the readme", &shorten);
    picture(&mut window, "form");
    click(&mut window, "Put it on the timeline");
    wait_for_text(&mut window, "go?");
    click(&mut window, "Add it here");
    wait_for_text(&mut window, "1 working");
    wait_for_state(&mut window, &fixture, |state| {
        let run = state.runs.get("shorten-the-readme");
        run.is_some_and(|run| run.approved_at.is_some())
    });
    let runs = saved(&fixture).runs;
    let readme = &runs["shorten-the-readme"];
    assert!(readme.after.is_empty());
    assert_eq!(readme.tasks[0].spec.brief, shorten);

    // Nothing starts while everything gets its place.
    click(&mut window, "Stop alpha");

    add(
        &mut window,
        "Check the usage guide",
        &format!("{script}Read it as a beginner."),
    );
    pick(&mut window, "Model", "small");
    click(&mut window, "Codex");
    pick(&mut window, "Model", "large");
    pick(&mut window, "Effort", "medium");
    click(&mut window, "Put it on the timeline");
    wait_for_text(&mut window, "go?");
    picture(&mut window, "placing");
    click(&mut window, "Add it here");
    wait_for_state(&mut window, &fixture, |state| state.runs.len() == 3);
    let check = saved(&fixture).runs["check-the-usage-guide"].clone();
    assert_eq!(check.tasks[0].spec.provider, "codex");
    assert_eq!(check.tasks[0].choice.to_string(), "large, medium effort");

    click(&mut window, "Add a time");
    let field = window.get_by_role_and_label(Role::TextInput, "at");
    field.focus();
    window.run_steps(2);
    window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    window.run_steps(2);
    window
        .get_by_role_and_label(Role::TextInput, "at")
        .type_text("25:00");
    window.run_steps(3);
    wait_for_text(&mut window, "Write the time like 23:00.");
    window.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    window.run_steps(2);
    window
        .get_by_role_and_label(Role::TextInput, "at")
        .type_text("23:59");
    window.run_steps(3);
    picture(&mut window, "time");
    click(&mut window, "Add it");
    // The last place is in front of the time, and a drag puts it behind.
    let update = format!("{script}Only the small ones.");
    add(&mut window, "Update the packages", &update);
    click(&mut window, "Put it on the timeline");
    wait_for_text(&mut window, "go?");
    drag(&mut window, "Update the packages", 330.0, 0.0);
    // The other agent has other models, so both are asked for again.
    drag(&mut window, "Update the packages", 0.0, 168.0);
    wait_for_text(&mut window, "It needs a model.");
    picture(&mut window, "placed-other");
    drag(&mut window, "Update the packages", 0.0, -168.0);
    pick(&mut window, "Model", "large");
    wait_for_text(&mut window, "It needs an effort.");
    pick(&mut window, "Effort", "high");
    picture(&mut window, "placed");
    click(&mut window, "Add it here");
    wait_for_state(&mut window, &fixture, |state| state.runs.len() == 4);
    let packages = &saved(&fixture).runs["update-the-packages"];
    assert_eq!(packages.tasks[0].choice.to_string(), "large, high effort");
    let start = packages.start_at;
    assert!(start.is_some_and(|start| start > fixture.clock.now()));
    picture(&mut window, "timeline");

    // To the front of the other lane, where it doesn't wait for anything.
    let end = lift(&mut window, "Shorten the readme", -60.0, 140.0);
    picture(&mut window, "lifted");
    window.drop_at(end);
    window.run_steps(3);
    wait_for_state(&mut window, &fixture, |state| {
        state.runs["shorten-the-readme"].tasks[0].spec.provider == "codex"
    });
    // Behind the time, which makes it wait as long.
    drag(&mut window, "Shorten the readme", 900.0, 0.0);
    wait_for_state(&mut window, &fixture, |state| {
        state.runs["shorten-the-readme"].start_at == start
    });
    click(&mut window, "Shorten the readme");
    picture(&mut window, "clip");
    click(&mut window, "Start alpha");
    click(&mut window, "Start it now");
    wait_for_state(&mut window, &fixture, |state| {
        state.runs["shorten-the-readme"].start_at.is_none()
    });

    // The flag of a time changes it for everything behind it.
    click(&mut window, "alpha");
    let flag = egui_kittest::kittest::By::new().role(Role::Button);
    window.get(flag.label_contains("23:59")).click();
    window.run_steps(3);
    click(&mut window, "Remove the time");
    wait_for_state(&mut window, &fixture, |state| {
        state.runs["update-the-packages"].start_at.is_none()
    });

    // The timeline gets shorter when they end, which would move an open list away from the pointer.
    wait_for_state(&mut window, &fixture, |state| {
        let short = ["shorten-the-readme", "check-the-usage-guide"];
        short.iter().all(|run| state.runs[*run].is_done())
    });
    click(&mut window, "Update the packages");
    click(&mut window, "Change");
    type_into(
        &mut window,
        Role::MultilineTextInput,
        "Description",
        " Really.",
    );
    pick(&mut window, "Model", "small");
    // It doesn't know the effort that the other model had.
    pick(&mut window, "Effort", "low");
    picture(&mut window, "change");
    // What was typed is still there after a look at the details.
    click(&mut window, "Details");
    click(&mut window, "Change");
    click(&mut window, "Save");
    wait_for_state(&mut window, &fixture, |state| {
        let run = &state.runs["update-the-packages"];
        run.tasks[0].spec.brief.contains("Really.")
    });
    let packages = saved(&fixture).runs["update-the-packages"].clone();
    assert_eq!(packages.tasks[0].choice.to_string(), "small, low effort");

    // To the row below, which runs at the same time as the first one.
    click(&mut window, "alpha");
    let end = lift(&mut window, "Update the packages", 20.0, 90.0);
    picture(&mut window, "lifted-below");
    window.drop_at(end);
    window.run_steps(3);
    wait_for_state(&mut window, &fixture, |state| {
        let packages = &state.runs["update-the-packages"];
        packages.row == Some(1) && packages.has_started()
    });
    picture(&mut window, "row-below");

    // A whole handoff in the description brings everything with it, and still needs a yes.
    click(&mut window, "Add a handoff");
    let whole = named("whole", "Whole", &task("a", "codex", "", ""));
    type_into(&mut window, Role::MultilineTextInput, "Description", &whole);
    wait_for_text(&mut window, "This is a complete handoff");
    click(&mut window, "Add to the queue");
    wait_for_state(&mut window, &fixture, |state| {
        state.runs.contains_key("whole")
    });
    assert!(saved(&fixture).runs["whole"].approved_at.is_none());

    // Finished work stays on the timeline.
    fs::write(gate, "").unwrap();
    wait_for_state(&mut window, &fixture, |state| state.runs["guide"].is_done());
    click(&mut window, "Timeline");
    window.set_size(egui::vec2(1280.0, 1500.0));
    click(&mut window, "Write the usage guide");
    wait_for_text(&mut window, "Instructions");
    picture(&mut window, "history");
    stop(&mut window, server);
}

/// Checks the explanation and the first try that it offers.
#[test]
fn the_guide_offers_a_first_try() {
    let fixture = Fixture::new();
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_for_text(&mut window, "Nothing to do yet.");
    picture(&mut window, "nothing");
    click(&mut window, "How ettin works");
    wait_for_text(&mut window, "You write a handoff");
    picture(&mut window, "guide");
    // Another project needs the person too, but the new one has to open.
    let file = fixture.path("alpha", "handoff.toml");
    fs::write(&file, handoff("old", "alpha", &task("a", "codex", "", ""))).unwrap();
    let file = file.to_str().unwrap();
    assert_eq!(client(&fixture, &["submit", file]).0, 0);
    wait_for_text(&mut window, "1 wants to start");
    click(&mut window, "Try it");
    wait_for_text(&mut window, "Can these 2 handoffs start?");
    picture(&mut window, "practice");
    let mut runs = saved(&fixture).runs;
    runs.remove("old");
    assert_eq!(runs["practice-check"].after, ["practice-poem"]);
    assert!(runs.values().all(|run| run.approved_at.is_none()));
    click(&mut window, "Start all");
    wait_for_state(&mut window, &fixture, |state| {
        let mut runs = state.runs.values().filter(|run| run.project == "practice");
        runs.all(|run| run.approved_at.is_some())
    });
    stop(&mut window, server);
}

/// Checks the first start, before anything exists.
#[test]
fn empty_installation() {
    let fixture = Fixture::new();
    fs::remove_dir_all(fixture.home.path().join("projects")).unwrap();
    let mut window = open(&fixture);
    wait_for_text(&mut window, "ettin is turned off");
    wait_for_text(&mut window, "Which folder should we work in?");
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
    wait_for_text(&mut window, "Who works for you?");
    wait_for_text(&mut window, "Ready, signed in with a subscription");
    wait_for_text(&mut window, "not found on this computer");
    picture(&mut window, "setup");
    click(&mut window, "Save and start");
    wait_for_text(&mut window, "The settings are saved");
    wait_for_text(&mut window, "Nothing to do yet.");
    let settings = fixture.home.settings().unwrap();
    assert_eq!(settings.providers.keys().collect::<Vec<_>>(), ["claude"]);

    let folder = fixture.path("beta", "code");
    click(&mut window, "+ Add a project");
    wait_for_text(&mut window, "Add a project");
    window.get_by_label("Folder").focus();
    window.run_steps(2);
    window
        .get_by_label("Folder")
        .type_text(&folder.display().to_string());
    window.run_steps(3);
    picture(&mut window, "project");
    click(&mut window, "Add");
    wait_for_text(&mut window, "code is ready. Add a first handoff");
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
    wait_for_text(&mut window, "Nothing to do yet.");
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
    click(&mut window, "beta");
    menu(&mut window, "beta", "Project settings");
    choose_automatic(&mut window);
    common::wait_for(|| automatic("beta"));
    assert!(!automatic("alpha"));
    wait_for_text(&mut window, "start by themselves from now on");

    // The same choice is there while a project is added. The page behind must not have it too.
    click(&mut window, "alpha");
    click(&mut window, "+ Add a project");
    let folder = fixture.path("beta", "code").display().to_string();
    type_into(&mut window, Role::TextInput, "Folder", &folder);
    choose_automatic(&mut window);
    click(&mut window, "Add");
    wait_for_text(&mut window, "code is ready. Add a first handoff");
    assert!(automatic("code"));

    // A run of that project needs nobody.
    let file = fixture.path("beta", "handoff.toml");
    fs::write(
        &file,
        handoff("alone", "beta", &task("a", "claude", "", "")),
    )
    .unwrap();
    assert_eq!(client(&fixture, &["submit", file.to_str().unwrap()]).0, 0);
    wait_for_state(&mut window, &fixture, |state| {
        // The window can show it a moment later than the command line.
        state
            .runs
            .get("alone")
            .is_some_and(ettin::model::Run::is_done)
    });
    click(&mut window, "beta");
    click(&mut window, "Simulated night");
    wait_for_text(&mut window, "Started without asking");
    picture(&mut window, "automatic");

    assert!(window.state().wants_tray());
    window.state().caller().call(WindowCall::Quit);
    stop(&mut window, server);
    desktop.start_with_windows(false).unwrap();
    ettin::process::delete_registry_key(&key).unwrap();
}

/// Checks that the choice of a project can be taken back.
#[test]
fn automatic_start_can_be_taken_back() {
    let fixture = Fixture::new();
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_until_online(&mut window);
    click(&mut window, "beta");
    menu(&mut window, "beta", "Project settings");
    for wanted in [true, false, true, false] {
        choose_automatic(&mut window);
        wait_for_state(&mut window, &fixture, |state| {
            let beta = state.projects.get("beta");
            beta.is_some_and(|project| project.automatic) == wanted
        });
        // The message has to agree with what was saved.
        let news = if wanted {
            "start by themselves from now on"
        } else {
            "wait for your OK from now on"
        };
        wait_for_text(&mut window, news);
    }
    stop(&mut window, server);
}

/// Checks that a stopped project starts nothing while others go on, and that both can be seen.
#[test]
fn projects_start_and_stop_on_their_own() {
    let fixture = Fixture::new();
    let server = serve(&fixture);
    let mut window = open(&fixture);
    click(&mut window, "alpha");
    click(&mut window, "Stop alpha");
    wait_for_text(&mut window, "Stopped, so nothing new starts here.");
    for project in ["alpha", "beta"] {
        let file = fixture.path(project, "handoff.toml");
        let text = handoff(project, project, &task("a", "claude", "", ""));
        fs::write(&file, text).unwrap();
        assert_eq!(client(&fixture, &["submit", file.to_str().unwrap()]).0, 0);
        click(&mut window, project);
        click(&mut window, "Start it");
    }
    wait_for_state(&mut window, &fixture, |state| {
        state
            .runs
            .get("beta")
            .is_some_and(ettin::model::Run::is_done)
    });
    let state = saved(&fixture);
    assert!(state.runs["alpha"].approved_at.is_some() && !state.runs["alpha"].has_started());
    wait_for_text(&mut window, "Stopped, 1 waiting");
    click(&mut window, "alpha");
    wait_for_text(&mut window, "When you start alpha");
    let shown = client(&fixture, &["show", "alpha"]).1;
    assert!(shown.contains("the user stopped the project"), "{shown}");
    picture(&mut window, "stopped");
    click(&mut window, "Start alpha");
    wait_for_state(&mut window, &fixture, |state| state.runs["alpha"].is_done());
    stop(&mut window, server);
}

/// Checks that projects can be put into a group, and removed without losing the real folder.
#[test]
fn projects_can_be_grouped_and_removed() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    fixture.start(&mut scheduler, "old", &task("a", "claude", "", ""));
    fixture.finish(&mut scheduler);
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    let group = |name: &str| saved(&fixture).projects.get(name)?.group.clone();
    click(&mut window, "beta");
    menu(&mut window, "beta", "Project settings");
    type_into(&mut window, Role::TextInput, "New group", "Games");
    click(&mut window, "Create");
    common::wait_for(|| group("beta").as_deref() == Some("Games"));
    wait_for_text(&mut window, "Group Games");
    picture(&mut window, "options");
    click(&mut window, "Group Games");
    assert!(
        window
            .query_by_role_and_label(Role::Button, "beta")
            .is_none()
    );
    click(&mut window, "Group Games");
    window.get_by_role_and_label(Role::Button, "beta");

    click(&mut window, "alpha");
    menu(&mut window, "alpha", "Project settings");
    // The side bar has the same word as a heading.
    let choice = window.get_by_role_and_label(Role::Button, "Games");
    choice.click();
    window.run_steps(3);
    common::wait_for(|| group("alpha").as_deref() == Some("Games"));
    click(&mut window, "Remove alpha");
    wait_for_text(&mut window, "Remove alpha from ettin?");
    picture(&mut window, "remove");
    click(&mut window, "Keep it");
    assert!(saved(&fixture).runs.contains_key("old"));
    click(&mut window, "Remove alpha");
    click(&mut window, "Remove it");
    wait_for_state(&mut window, &fixture, |state| state.runs.is_empty());
    let state = saved(&fixture);
    assert!(state.attempts.is_empty() && !state.projects.contains_key("alpha"));
    assert_eq!(fixture.home.projects(), ["beta"]);
    assert!(
        fixture
            .home
            .path()
            .join("removed/alpha/project.toml")
            .exists()
    );
    assert!(fixture.path("alpha", "code").exists());
    wait_for_text(&mut window, "Its own folder is untouched.");
    stop(&mut window, server);
}

/// Checks that the menu of a project works, and that removing it ends its agents first.
#[test]
fn a_right_click_opens_the_menu_of_a_project() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let slow = task("a", "claude", "", "[[attempt]]\nseconds = 60");
    fixture.start(&mut scheduler, "slow", &slow);
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_for_text(&mut window, "1 working");
    click(&mut window, "beta");
    menu(&mut window, "alpha", "Project settings");
    wait_for_text(&mut window, "Settings of alpha");
    menu(&mut window, "alpha", "Stop the project");
    wait_for_state(&mut window, &fixture, |state| {
        let known = state.projects.get("alpha");
        known.is_some_and(|project| project.stopped)
    });
    menu(&mut window, "alpha", "Remove it from ettin");
    wait_for_text(&mut window, "An agent is working in it right now");
    picture(&mut window, "remove-busy");
    click(&mut window, "Remove it");
    wait_for_state(&mut window, &fixture, |state| state.runs.is_empty());
    assert_eq!(fixture.home.projects(), ["beta"]);
    stop(&mut window, server);
}

/// Checks that everything about a handoff can be read, with what its agent did.
#[test]
fn details_are_readable() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let say: Vec<String> = (1..=12)
        .map(|number| format!("'Step **{number}** changes `file_{number}.rs`.'"))
        .collect();
    let findings = "findings = [{ severity = 'minor', kind = 'technical', description = \
        'The function `load()` in **save.rs** ignores old files.' }]";
    let script = format!(
        "[[attempt]]\nsay = [{}]\nunmet = true\n[[attempt]]\nsay = [{}]\n{findings}\n\
        summary = 'All old files load again. The change is in `save.rs`.'",
        say[..2].join(", "),
        say.join(", ")
    );
    let brief = "# Goal\nLoad files of **version 1** again.\n\n- Edit only `save.rs`.\n- Keep the \
        format.\n\n1. Read the old file.\n2. Write a new one.\n";
    let tasks = task(
        "fix",
        "claude",
        "write = ['code']\ncriteria = ['old-files-load', 'format-kept']",
        &script,
    );
    let tasks = tasks.replace("Do fix.\n", brief);
    fixture.start(&mut scheduler, "load", &tasks);
    fixture.finish(&mut scheduler);
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    window.set_size(egui::vec2(1280.0, 1700.0));
    click(&mut window, "Simulated night");
    wait_for_text(&mut window, "What Claude did");
    wait_for_text(&mut window, "Old files load");
    wait_for_text(&mut window, "Step 12 changes");
    picture(&mut window, "details");
    let first = |window: &Harness<'_, Dashboard>| {
        let steps = window.query_all_by_label_contains("Step 1 changes");
        steps.count()
    };
    assert_eq!(first(&window), 0);
    click(&mut window, "Show everything");
    assert_eq!(first(&window), 1);
    click(&mut window, "Attempt 1");
    wait_for_text(&mut window, "is not met or has no evidence");
    stop(&mut window, server);
}

/// Checks that the icon next to the clock can end the agents together with the window.
#[test]
fn quitting_can_stop_all_agents() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let slow = task("a", "claude", "", "[[attempt]]\nseconds = 60");
    fixture.start(&mut scheduler, "slow", &slow);
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_for_text(&mut window, "1 working");
    window.state().caller().call(WindowCall::StopAndQuit);
    common::wait_for(|| {
        window.step();
        server.is_finished()
    });
    server.join().unwrap();
    let state = saved(&fixture);
    assert!(state.open_attempts().next().is_none());
    assert_eq!(state.runs["slow"].tasks[0].status, TaskStatus::Pending);
}

/// Checks that no button changes its size or moves others while the pointer is on it.
#[test]
fn buttons_keep_their_size() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let tasks = task("a", "claude", "", "");
    submit(&mut scheduler, &named("one", "First", &tasks));
    submit(&mut scheduler, &named("two", "Second", &tasks));
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_for_text(&mut window, "Can these 2 handoffs start?");
    window.set_size(egui::vec2(1280.0, 1300.0));
    let places = |window: &Harness<'_, Dashboard>| {
        let buttons = window.query_all_by_role(Role::Button);
        buttons.map(|button| button.rect()).collect::<Vec<_>>()
    };
    for page in ["alpha", "Timeline", "Settings", "How ettin works"] {
        click(&mut window, page);
        window.hover_at(egui::pos2(1270.0, 5.0));
        window.run_steps(3);
        let before = places(&window);
        assert!(before.len() > 4, "{page} has too few buttons");
        for button in &before {
            window.hover_at(button.center());
            window.run_steps(3);
            let cursor = window.output().platform_output.cursor_icon;
            assert_ne!(cursor, egui::CursorIcon::Default, "{page}: {button}");
            assert_eq!(places(&window), before, "{page}: {button}");
        }
    }
    stop(&mut window, server);
}

/// Checks that the window can be used after an update before the scheduler upgraded the database.
#[test]
fn old_databases_wait_for_the_scheduler() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    fixture.start(&mut scheduler, "waits", &task("a", "claude", "", ""));
    drop(scheduler);
    let old = rusqlite::Connection::open(fixture.home.database()).unwrap();
    old.pragma_update(None, "user_version", 3).unwrap();
    drop(old);
    let mut window = open(&fixture);
    wait_for_text(&mut window, "ettin is turned off");
    wait_for_text(&mut window, "alpha");
    let problems = window.query_all_by_label_contains("the database has version");
    assert_eq!(problems.count(), 0);

    let server = serve(&fixture);
    wait_for_text(&mut window, "Stopped, so nothing new starts here.");
    wait_for_text(&mut window, "Stopped, 1 waiting");
    stop(&mut window, server);
}

/// Checks every place that lets handoffs run at the same time, and how several of them look.
#[test]
fn handoffs_can_run_side_by_side() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let gate = fixture.path("alpha", "gate");
    let slow = format!("[[attempt]]\nwait_for = '{}'", gate.display());
    let slow = task("a", "claude", "write = ['code']", &slow);
    for (run, title) in [
        ("sounds", "Add the sounds"),
        ("menus", "Rework the menus"),
        ("saves", "Fix the save files"),
    ] {
        submit(&mut scheduler, &named(run, title, &slow));
    }
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_until_online(&mut window);
    wait_for_text(&mut window, "Start all at the same time");
    picture(&mut window, "together");
    click(&mut window, "Start all at the same time");
    wait_for_text(&mut window, "3 working");
    picture(&mut window, "parallel");
    assert!(saved(&fixture).runs.values().all(|run| run.parallel));

    let add = |window: &mut Harness<'_, Dashboard>, title: &str| {
        click(window, "Add a handoff");
        type_into(window, Role::TextInput, "Name", title);
        let brief = "```script\n[[attempt]]\ncheck = ['build']\n```";
        type_into(window, Role::MultilineTextInput, "Description", brief);
        pick(window, "Model", "small");
        pick(window, "Effort", "low");
    };
    add(&mut window, "Write the credits");
    click(&mut window, "Put it on the timeline");
    wait_for_text(&mut window, "go?");
    // Three rows are in use, and it needs another one to start at once.
    drag(&mut window, "Write the credits", 0.0, 320.0);
    picture(&mut window, "parallel-place");
    click(&mut window, "Add it here");
    wait_for_state(&mut window, &fixture, |state| {
        let run = state.runs.get("write-the-credits");
        run.is_some_and(|run| run.is_done())
    });
    let credits = saved(&fixture).runs["write-the-credits"].clone();
    assert!(credits.parallel);
    assert_eq!(credits.tasks[0].spec.provider, "claude");

    let after = named("texts", "Translate the texts", &slow);
    let file = fixture.path("alpha", "handoff.toml");
    fs::write(&file, after).unwrap();
    assert_eq!(client(&fixture, &["submit", file.to_str().unwrap()]).0, 0);
    wait_for_text(&mut window, "Start it next to the others");
    picture(&mut window, "together-one");
    click(&mut window, "Start it next to the others");
    wait_for_text(&mut window, "4 working");
    picture(&mut window, "parallel-timeline");
    // The others stand in rows of their own, which already says it.
    click(&mut window, "Translate the texts");
    wait_for_text(&mut window, "It runs at the same time as others.");
    wait_for_text(&mut window, "Ran next to");
    picture(&mut window, "parallel-details");
    fs::write(gate, "").unwrap();
    stop(&mut window, server);
}

/// Checks that a long history keeps its place while a new handoff is put on the timeline.
#[test]
fn the_timeline_stays_where_it_is() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    for run in ["one", "two", "three", "four", "five", "six"] {
        submit(
            &mut scheduler,
            &named(run, run, &task("a", "claude", "", "")),
        );
        common::approve(&mut scheduler, run);
        fixture.finish(&mut scheduler);
        let later = fixture.clock.now() + jiff::SignedDuration::from_mins(1);
        fixture.clock.advance_to(later);
    }
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_until_online(&mut window);
    let left = |window: &Harness<'_, Dashboard>, title: &str| {
        let clip = window.get_by_role_and_label(Role::Button, title);
        clip.rect().left()
    };
    let (first, last) = (left(&window, "one"), left(&window, "six"));
    assert!(first < 0.0 && last > 300.0, "{first} {last}");
    click(&mut window, "Add a handoff");
    type_into(&mut window, Role::TextInput, "Name", "Seven");
    type_into(
        &mut window,
        Role::MultilineTextInput,
        "Description",
        "```script\n[[attempt]]\ncheck = ['build']\n```",
    );
    pick(&mut window, "Model", "small");
    pick(&mut window, "Effort", "low");
    click(&mut window, "Put it on the timeline");
    wait_for_text(&mut window, "go?");
    assert_eq!(left(&window, "six"), last);
    click(&mut window, "Add it here");
    wait_for_state(&mut window, &fixture, |state| {
        state.runs.get("seven").is_some_and(|run| run.is_done())
    });
    wait_for_text(&mut window, "Nothing to do");
    window.run_steps(5);
    picture(&mut window, "seventh");
    // The line for now is where it was, with the new one in front of it.
    assert_eq!(left(&window, "Seven"), last);
    // Dragging beside the clips shows what is further back.
    let start = egui::pos2(1100.0, 230.0);
    window.drag_at(start);
    window.run_steps(1);
    window.hover_at(start + egui::vec2(150.0, 0.0));
    window.run_steps(2);
    window.drop_at(start + egui::vec2(150.0, 0.0));
    window.run_steps(3);
    assert!(left(&window, "Seven") > last + 100.0);
    picture(&mut window, "scrolled");
    stop(&mut window, server);
}

/// Checks that a handoff that waits for its turn can be started anyway.
#[test]
fn a_waiting_handoff_can_start_now() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let gate = fixture.path("alpha", "gate");
    let slow = format!("[[attempt]]\nwait_for = '{}'", gate.display());
    let slow = task("a", "claude", "write = ['code']", &slow);
    for (run, title) in [("sounds", "Add the sounds"), ("menus", "Rework the menus")] {
        submit(&mut scheduler, &named(run, title, &slow));
        common::approve(&mut scheduler, run);
    }
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_until_online(&mut window);
    wait_for_text(&mut window, "1 working");
    // Both were added at the same moment, so their names decide which one comes first.
    click(&mut window, "Add the sounds");
    wait_for_text(&mut window, "Start it now");
    picture(&mut window, "waiting-details");
    click(&mut window, "Start it now");
    wait_for_state(&mut window, &fixture, |state| {
        state.open_attempts().count() == 2
    });
    assert!(saved(&fixture).runs["sounds"].parallel);
    fs::write(gate, "").unwrap();
    stop(&mut window, server);
}

/// Checks that the column of a clip decides when it starts, also in the lane of the other agent, and that
/// a handoff on hold is either passed or stops its row.
#[test]
fn places_decide_when_work_starts() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let quick = task("a", "claude", "write = ['code']", "[[attempt]]");
    for (run, title) in [
        ("a", "Draw the map"),
        ("b", "Paint the map"),
        ("c", "Fill the map"),
        ("d", "Test the map"),
        ("e", "Write the story"),
        ("f", "Check the story"),
    ] {
        submit(&mut scheduler, &named(run, title, &quick));
        common::approve(&mut scheduler, run);
        let later = fixture.clock.now() + jiff::SignedDuration::from_secs(1);
        fixture.clock.advance_to(later);
    }
    let stop_project = ipc::Request::SetStopped {
        project: "alpha".to_owned(),
        stopped: true,
    };
    scheduler.handle(stop_project).unwrap();
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    window.set_size(egui::vec2(1900.0, 1000.0));
    wait_until_online(&mut window);
    wait_for_text(&mut window, "Stopped, 6 waiting");
    let place = |window: &Harness<'_, Dashboard>, title: &str| {
        window
            .get_by_role_and_label(Role::Button, title)
            .rect()
            .center()
    };
    let column = 204.0;

    // Into a new row below the third one.
    let target = place(&window, "Fill the map");
    let start = place(&window, "Write the story");
    let end = lift(
        &mut window,
        "Write the story",
        target.x - start.x + 10.0,
        90.0,
    );
    picture(&mut window, "beside-lifted");
    window.drop_at(end);
    // It is there at once, without any answer yet, and stays there.
    window.run_steps(1);
    for _ in 0..40 {
        window.step();
        assert_eq!(place(&window, "Write the story").x, target.x);
        thread::sleep(Duration::from_millis(20));
    }
    wait_for_state(&mut window, &fixture, |state| {
        state.runs["e"].beside.as_deref() == Some("c")
    });
    // To the other agent, below the fourth one.
    let target = place(&window, "Test the map");
    let start = place(&window, "Check the story");
    let end = lift(
        &mut window,
        "Check the story",
        target.x - start.x,
        2.0 * 116.0 + 60.0,
    );
    picture(&mut window, "beside-codex");
    window.drop_at(end);
    wait_for_state(&mut window, &fixture, |state| {
        let run = &state.runs["f"];
        run.beside.as_deref() == Some("d") && run.provider() == Some("codex")
    });
    assert_eq!(place(&window, "Check the story").x, target.x);

    // What stands below a place stays there when the clip above moves away.
    drag(&mut window, "Fill the map", -column * 1.4, 0.0);
    wait_for_state(&mut window, &fixture, |state| {
        state.runs["e"].beside.as_deref() == Some("b")
    });

    click(&mut window, "Paint the map");
    picture(&mut window, "wide-details");
    click(&mut window, "Put on hold");
    picture(&mut window, "hold");
    click(&mut window, "Stop the row here");
    wait_for_text(&mut window, "On hold, stops its row");
    wait_for_text(&mut window, "nothing behind it in its row starts");
    click(&mut window, "Fill the map");
    click(&mut window, "Put on hold");
    click(&mut window, "Skip this one");
    wait_for_text(&mut window, "On hold, gets skipped");
    picture(&mut window, "held");
    click(&mut window, "Change");
    picture(&mut window, "wide-change");

    click(&mut window, "Start alpha");
    wait_for_state(&mut window, &fixture, |state| state.runs["a"].is_done());
    window.run_steps(20);
    wait_for_text(&mut window, "After \u{201c}Paint the map\u{201d}");
    let runs = saved(&fixture).runs;
    assert!(
        ["b", "c", "d", "e", "f"]
            .iter()
            .all(|id| !runs[*id].has_started())
    );
    picture(&mut window, "stopped-row");
    click(&mut window, "Paint the map");
    click(&mut window, "Continue");
    wait_for_state(&mut window, &fixture, |state| {
        ["b", "d", "e", "f"]
            .iter()
            .all(|id| state.runs[*id].is_done())
    });
    assert!(!saved(&fixture).runs["c"].has_started());
    click(&mut window, "How ettin works");
    picture(&mut window, "wide-guide");
    stop(&mut window, server);
}

/// Checks that a full timeline shows where a new handoff goes, and that nothing jumps while a person holds
/// a clip at the edge of the window.
#[test]
fn a_full_timeline_scrolls_smoothly() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let quick = task("a", "claude", "write = ['code']", "");
    for number in 1..=9 {
        let run = format!("n{number}");
        submit(
            &mut scheduler,
            &named(&run, &format!("Number {number}"), &quick),
        );
        common::approve(&mut scheduler, &run);
        let later = fixture.clock.now() + jiff::SignedDuration::from_secs(1);
        fixture.clock.advance_to(later);
    }
    let stop_project = ipc::Request::SetStopped {
        project: "alpha".to_owned(),
        stopped: true,
    };
    scheduler.handle(stop_project).unwrap();
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_until_online(&mut window);
    wait_for_text(&mut window, "Stopped, 9 waiting");
    let left = |window: &Harness<'_, Dashboard>, title: &str| {
        window
            .get_by_role_and_label(Role::Button, title)
            .rect()
            .left()
    };

    // Held at the right edge, the others only move to the left until the end is reached.
    let start = left(&window, "Number 1");
    lift(&mut window, "Number 1", 1260.0 - start, 0.0);
    let mut last = left(&window, "Number 3");
    for _ in 0..400 {
        window.step();
        let next = left(&window, "Number 3");
        assert!(next <= last, "it went back from {last} to {next}");
        last = next;
    }
    let held = left(&window, "Number 1");
    for _ in 0..20 {
        window.step();
        assert_eq!(left(&window, "Number 3"), last);
        assert_eq!(left(&window, "Number 1"), held);
    }
    picture(&mut window, "edge");
    window.drop_at(egui::pos2(1260.0, 250.0));
    wait_for_state(&mut window, &fixture, |state| {
        let places = |id: &str| state.runs[id].place().0;
        places("n1") > places("n9")
    });
    // Back to the beginning, so that the end is out of sight.
    drag(&mut window, "Number 1", -100.0, 0.0);
    window.run_steps(5);

    click(&mut window, "Add a handoff");
    type_into(&mut window, Role::TextInput, "Name", "Number 10");
    type_into(
        &mut window,
        Role::MultilineTextInput,
        "Description",
        "More.",
    );
    pick(&mut window, "Model", "small");
    pick(&mut window, "Effort", "low");
    click(&mut window, "Put it on the timeline");
    wait_for_text(&mut window, "go?");
    window.run_steps(5);
    picture(&mut window, "placing-full");
    let place = window
        .get_by_role_and_label(Role::Button, "Number 10")
        .rect();
    assert!(place.left() > 352.0 && place.right() < 1280.0, "{place:?}");
    click(&mut window, "Add it here");
    wait_for_state(&mut window, &fixture, |state| state.runs.len() == 10);
    stop(&mut window, server);
}

/// Checks that the panel keeps its places while a person clicks from one handoff to the next, also if the
/// page is scrolled and one of them has much less to show.
#[test]
fn the_panel_stays_where_it_is() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let quick = task("a", "claude", "write = ['code']", "");
    let long = quick.replace("Do a.", &"Do a.\n\n".repeat(30));
    let criteria = task(
        "a",
        "claude",
        "write = ['code']\ncriteria = ['old-files-load']",
        "",
    );
    for (run, title, work) in [
        ("done", "Finished one", &long),
        ("rules", "One with rules", &criteria),
        ("plain", "Plain one", &quick),
        ("skipped", "Skipped one", &quick),
        ("stops", "Stopping one", &quick),
        ("last", "Last one", &quick),
    ] {
        submit(&mut scheduler, &named(run, title, work));
        common::approve(&mut scheduler, run);
        let later = fixture.clock.now() + jiff::SignedDuration::from_secs(1);
        fixture.clock.advance_to(later);
        if run == "done" {
            fixture.finish(&mut scheduler);
        }
    }
    for (run, row) in [("skipped", false), ("stops", true)] {
        let run = run.to_owned();
        scheduler.handle(ipc::Request::Pause { run, row }).unwrap();
    }
    let place = ettin::engine::Arrangement {
        after: vec!["rules".to_owned()],
        ..Default::default()
    };
    let project = "alpha".to_owned();
    for request in [
        ipc::Request::SetStopped {
            project,
            stopped: true,
        },
        ipc::Request::Arrange {
            run: "last".to_owned(),
            provider: None,
            place,
        },
    ] {
        let reply = scheduler.handle(request).unwrap();
        assert!(matches!(reply, ipc::Reply::Done { .. }), "{reply:?}");
    }
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    window.set_size(egui::vec2(1800.0, 860.0));
    wait_until_online(&mut window);
    wait_for_text(&mut window, "5 waiting");
    let places = |window: &Harness<'_, Dashboard>| {
        [
            "Add a time",
            "Copy the report",
            "Model",
            "May edit",
            "Instructions",
        ]
        .map(|label| {
            let found = window.get_all_by_label(label).next().unwrap();
            found.rect().min
        })
    };
    let open = |window: &mut Harness<'_, Dashboard>, title: &str| {
        // Without click(), which would scroll the page itself.
        window.get_by_role_and_label(Role::Button, title).click();
        window.run_steps(10);
        picture(window, &format!("still-{}", title.replace(' ', "-")));
        // The title of the panel, next to the name of the clip.
        assert_eq!(window.get_all_by_label(title).count(), 2, "{title}");
        picture(window, &format!("still-{}", title.replace(' ', "-")));
    };
    open(&mut window, "Finished one");
    let first = places(&window);
    let titles = [
        "Plain one",
        "Skipped one",
        "Stopping one",
        "Last one",
        "One with rules",
        "Finished one",
    ];
    for title in titles {
        open(&mut window, title);
        assert_eq!(places(&window), first, "{title}");
    }

    // The long one lets the page scroll further than the others would.
    window.hover_at(egui::pos2(900.0, 780.0));
    window.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -90.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
    });
    window.run_steps(30);
    let scrolled = places(&window);
    assert!(scrolled[0].y < first[0].y - 50.0, "{scrolled:?}");
    for title in titles {
        open(&mut window, title);
        assert_eq!(places(&window), scrolled, "{title}");
    }
    stop(&mut window, server);
}

/// Checks that the open panel stays where it is when work in a row above it ends.
#[test]
fn ending_rows_leave_the_panel_in_place() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let gates = ["long", "short"].map(|run| fixture.path("alpha", run));
    for (run, gate) in ["long", "short"].into_iter().zip(&gates) {
        let work = format!("[[attempt]]\nwait_for = '{}'", gate.display());
        let text = named(run, run, &task("a", "claude", "", &work));
        let text = text.replacen("title", "parallel = true\ntitle", 1);
        submit(&mut scheduler, &text);
        common::approve(&mut scheduler, run);
    }
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_until_online(&mut window);
    wait_for_text(&mut window, "2 working");
    let top = |window: &Harness<'_, Dashboard>, label: &str| {
        let found = window.get_all_by_label(label).next().unwrap();
        found.rect().top()
    };
    picture(&mut window, "rows");
    let rows = ["long", "short"].map(|run| top(&window, run));
    window.get_by_role_and_label(Role::Button, "long").click();
    window.run_steps(10);
    assert!(rows[0] < rows[1], "{rows:?}");
    let before = top(&window, "Model");
    fs::write(&gates[1], "").unwrap();
    wait_for_state(&mut window, &fixture, |state| state.runs["short"].is_done());
    window.run_steps(30);
    picture(&mut window, "row-ended");
    assert_eq!(top(&window, "Model"), before);
    fs::write(&gates[0], "").unwrap();
    wait_for_state(&mut window, &fixture, |state| state.runs["long"].is_done());
    stop(&mut window, server);
}

/// Checks that the mouse wheel moves only what the pointer is on, also at both ends of the timeline.
#[test]
fn the_wheel_moves_what_is_below_it() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let long = task("a", "claude", "", "").replace("Do a.", &"Do a.\n\n".repeat(30));
    for run in ["one", "two", "three", "four", "five", "six"] {
        submit(&mut scheduler, &named(run, run, &long));
        common::approve(&mut scheduler, run);
        fixture.finish(&mut scheduler);
        let later = fixture.clock.now() + jiff::SignedDuration::from_mins(1);
        fixture.clock.advance_to(later);
    }
    drop(scheduler);
    let server = serve(&fixture);
    let mut window = open(&fixture);
    wait_until_online(&mut window);
    window.get_by_role_and_label(Role::Button, "six").click();
    window.run_steps(10);
    let place = |window: &Harness<'_, Dashboard>| {
        let clip = window.get_by_role_and_label(Role::Button, "one").rect().min;
        let page = window.get_by_label("Add a time").rect().top();
        (clip.x, page)
    };
    let wheel = |window: &mut Harness<'_, Dashboard>, at: egui::Pos2, way: f32| {
        window.hover_at(at);
        window.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, way),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Wheel,
        });
        window.run_steps(30);
    };
    let (start, page) = place(&window);
    // Beside the clips, there is only the timeline to move too.
    for at in [egui::pos2(700.0, 230.0), egui::pos2(290.0, 230.0)] {
        wheel(&mut window, at, 5000.0);
        let (first, top) = place(&window);
        assert!(first > start + 100.0, "{at}: {first} {start}");
        assert_eq!(top, page, "{at}");
        wheel(&mut window, at, 300.0);
        assert_eq!(place(&window), (first, page), "{at}");
        wheel(&mut window, at, -5000.0);
        let (last, top) = place(&window);
        assert!(last < first - 100.0, "{at}: {last} {first}");
        assert_eq!(top, page, "{at}");
        wheel(&mut window, at, -300.0);
        assert_eq!(place(&window), (last, page), "{at}");
    }
    let (clip, _) = place(&window);
    wheel(&mut window, egui::pos2(700.0, 700.0), -90.0);
    let (after, top) = place(&window);
    assert_eq!(after, clip);
    assert!(top < page - 50.0, "{top} {page}");
    stop(&mut window, server);
}
