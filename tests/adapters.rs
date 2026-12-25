//! The adapters of the real agents, with a simulated agent that answers in their formats.

mod common;

use common::{Fixture, find, progress, submit, task, wait_for};
use ettin::adapter::{self, Step};
use ettin::config::AdapterKind;
use ettin::host::{self, Exit, Launch};
use ettin::ipc::{ErrorCode, Reply, Request};
use ettin::model::{Ending, ModelChoice, TaskStatus};
use ettin::{files, tools};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Returns an installation whose providers use the adapters of the real agents.
fn real_adapters() -> Fixture {
    let fixture = Fixture::new();
    let file = fixture.home.path().join("config.toml");
    let text = fs::read_to_string(&file).unwrap();
    let text = text
        .replacen("adapter = 'fake'", "adapter = 'claude'", 1)
        .replacen("adapter = 'fake'", "adapter = 'codex'", 1);
    fs::write(file, text).unwrap();
    fixture
}

/// Prepares an attempt by hand, whose agent follows `script`, and returns its folder.
fn prepare(fixture: &Fixture, adapter: AdapterKind, args: &[&str], script: &str) -> PathBuf {
    let folder = fixture.attempt("night/a/1");
    let launch = Launch {
        attempt: "night/a/1".to_owned(),
        number: 1,
        adapter,
        program: env!("CARGO_BIN_EXE_ettin-fake-agent").into(),
        args: args.iter().map(|&text| text.to_owned()).collect(),
        directory: fixture.path("alpha", "code"),
        workspaces: Vec::new(),
        checks: BTreeMap::new(),
        check_locks: BTreeMap::new(),
        baseline: BTreeMap::new(),
        stall_seconds: 2,
    };
    files::write_json(&host::launch_file(&folder), &launch).unwrap();
    files::write_atomic(
        &host::prompt_file(&folder),
        format!("```script\n{script}\n```"),
    )
    .unwrap();
    folder
}

/// Runs the host of the attempt in `folder` with an additional variable and returns the exit record.
fn run_host(fixture: &Fixture, folder: &PathBuf, variable: &str) -> Exit {
    let mut command = common::ettin(fixture, &["host"]);
    assert!(
        command
            .arg(folder)
            .env(variable, "1")
            .status()
            .unwrap()
            .success()
    );
    files::read_json(&host::exit_file(folder)).unwrap().unwrap()
}

/// Checks a task with a check and its review, each done by another agent.
#[test]
fn both_agents_finish_work() {
    let fixture = real_adapters();
    let mut scheduler = fixture.open();
    let fields = "write = ['code']\nchecks = ['build']\ncriteria = ['works']";
    let script =
        "[[attempt]]\nedit = ['a.txt']\ncheck = ['build']\nsummary = 'Ask me@example.com.'";
    let tasks = task("build", "claude", fields, script)
        + &task(
            "fix",
            "codex",
            &format!("depends_on = ['build']\n{fields}"),
            script,
        );
    fixture.start(&mut scheduler, "night", &tasks);
    fixture.finish(&mut scheduler);
    for id in ["build", "fix"] {
        assert_eq!(progress(&scheduler, "night", id), (TaskStatus::Done, 1));
        assert_eq!(find(&scheduler, "night", id).outcome, "Ask <email>.");
        let folder = fixture.attempt(&format!("night/{id}/1"));
        let stream = fs::read_to_string(host::stream_file(&folder)).unwrap();
        assert!(stream.contains("Ask <email>.") && !stream.contains("example.com"));
        let prompt = fs::read_to_string(host::prompt_file(&folder)).unwrap();
        assert!(prompt.contains("`run_check`"));
    }
}

/// Checks that agents find their files when the home folder was given relative to another folder.
#[test]
fn relative_home_works() {
    let fixture = real_adapters();
    let mut scheduler = fixture.open();
    let fields = "write = ['code']\nchecks = ['build']";
    let script = "[[attempt]]\ncheck = ['build']";
    let tasks = task("a", "claude", fields, script) + &task("b", "codex", "", "");
    fixture.start(&mut scheduler, "night", &tasks);
    drop(scheduler);
    let home = fixture.home.path();
    let mut server = std::process::Command::new(env!("CARGO_BIN_EXE_ettin"))
        .args(["--home", "home", "serve"])
        .current_dir(home.parent().unwrap())
        .spawn()
        .unwrap();
    wait_for(|| {
        let text = common::client(&fixture, &["show", "night"]).1;
        !text.contains(" pending ") && !text.contains(" active ")
    });
    assert_eq!(common::client(&fixture, &["drain"]).0, 0);
    assert!(server.wait().unwrap().success());
    let report = common::client(&fixture, &["report", "night"]).1;
    assert!(report.contains("2 of 2 tasks done"), "{report}");
    // The simulated Codex doesn't read its schema, so the path is checked here.
    let launch: Launch = files::read_json(&host::launch_file(&fixture.attempt("night/b/1")))
        .unwrap()
        .unwrap();
    let flag = launch
        .args
        .iter()
        .position(|text| text == "--output-schema");
    assert!(PathBuf::from(&launch.args[flag.unwrap() + 1]).is_absolute());
}

/// Checks that an account with credits stops everything before the agent starts.
#[test]
fn credits_are_never_spent() {
    let fixture = Fixture::new();
    let folder = prepare(&fixture, AdapterKind::Codex, &["exec"], "");
    let exit = run_host(&fixture, &folder, "ETTIN_FAKE_CREDITS");
    assert!(
        matches!(&exit, Exit::Refused(Ending::Halt { reason }) if reason.contains("credits")),
        "{exit:?}"
    );
    assert!(!host::stream_file(&folder).exists());
}

/// Checks that a silent agent is ended long before it would finish by itself.
#[test]
fn stuck_agents_are_ended() {
    let fixture = Fixture::new();
    let script = "[[attempt]]\nseconds = 60";
    let folder = prepare(&fixture, AdapterKind::Fake, &[], script);
    let started = Instant::now();
    let exit = run_host(&fixture, &folder, "ETTIN_UNUSED");
    assert_eq!(exit, Exit::Stalled { seconds: 2 });
    assert!(started.elapsed() < Duration::from_secs(20));
}

/// Checks the conversation of an agent with the tool server.
#[test]
fn tools_answer_agents() {
    let fixture = Fixture::new();
    let mut scheduler = fixture.open();
    let gate = fixture.path("alpha", "gate");
    let script = format!("[[attempt]]\nwait_for = '{}'", gate.display());
    let fields = "write = ['code']\nchecks = ['build']";
    fixture.start(
        &mut scheduler,
        "night",
        &task("a", "claude", fields, &script),
    );
    scheduler.tick().unwrap();
    let folder = fixture.attempt("night/a/1");
    wait_for(|| host::stream_file(&folder).exists());

    let call = |name: &str| {
        json!({"id": 3, "method": "tools/call",
            "params": {"name": "run_check", "arguments": {"name": name}}})
    };
    let ask = |requests: &[Value]| -> Vec<Value> {
        let input: String = requests.iter().map(|line| format!("{line}\n")).collect();
        let mut output = Vec::new();
        tools::serve(&folder, input.as_bytes(), &mut output).unwrap();
        let text = String::from_utf8(output).unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let start =
        json!({"id": 1, "method": "initialize", "params": {"protocolVersion": "2099-01-01"}});
    let answers = ask(&[
        start,
        json!({"method": "notifications/initialized"}),
        json!({"id": 2, "method": "tools/list"}),
        call("build"),
        call("format-disk"),
        json!({"id": 4, "method": "resources/list"}),
    ]);
    assert_eq!(answers.len(), 5);
    assert_eq!(answers[0]["result"]["protocolVersion"], "2099-01-01");
    let schema = &answers[1]["result"]["tools"][0]["inputSchema"];
    assert_eq!(schema["properties"]["name"]["enum"], json!(["build"]));
    let text = |answer: &Value| answer["result"]["content"][0]["text"].to_string();
    assert!(text(&answers[2]).contains("'build' passed"));
    assert_eq!(answers[3]["result"]["isError"], true);
    assert_eq!(answers[4]["error"]["code"], -32601);

    fs::write(fixture.path("alpha", "code/broken"), "").unwrap();
    assert!(text(&ask(&[call("build")])[0]).contains("'build' failed"));
    fs::write(gate, "").unwrap();
    fixture.settle(&mut scheduler);
}

/// Checks that no plan can reach the files that decide what is true.
#[test]
fn own_files_are_out_of_reach() {
    let fixture = Fixture::new();
    let parent = fixture.home.path().parent().unwrap();
    let attempts = fixture.home.path().join("attempts");
    fs::create_dir_all(&attempts).unwrap();
    let project = format!(
        "[workspaces]\nall = '{}'\nattempts = '{}'\n",
        parent.display(),
        attempts.display()
    );
    fs::write(
        fixture.home.path().join("projects/alpha/project.toml"),
        project,
    )
    .unwrap();
    let mut scheduler = fixture.open();
    for name in ["all", "attempts"] {
        let text = common::handoff(
            "x",
            "alpha",
            &task("a", "claude", &format!("read = ['{name}']"), ""),
        );
        let request = Request::Submit {
            text,
            by: "test".to_owned(),
        };
        let reply = format!("{:?}", common::request(&mut scheduler, request));
        assert!(reply.contains("own folder"), "{reply}");
    }
    assert!(submit(
        &mut scheduler,
        &common::handoff("y", "beta", &task("a", "claude", "read = ['code']", "")),
    ));
}

/// Checks who decides about the model: the handoff, then the person who approves, then the settings.
#[test]
fn models_are_chosen_in_order() {
    let fixture = real_adapters();
    let settings = fixture.home.settings_file();
    let text = fs::read_to_string(&settings).unwrap();
    let default = "[providers.claude]\nmodel = 'sonnet'\neffort = 'low'\n";
    fs::write(&settings, text.replace("[providers.claude]\n", default)).unwrap();
    let mut scheduler = fixture.open();
    let read = |id: &str, more: &str| task(id, "claude", &format!("read = ['code']\n{more}"), "");
    let tasks = read("fixed", "model = 'opus'")
        + &read("chosen", "")
        + &read("usual", "")
        + &read("default", "");
    common::submit(&mut scheduler, &common::handoff("night", "alpha", &tasks));

    let choice = |model: Option<&str>, effort: Option<&str>| ModelChoice {
        model: model.map(str::to_owned),
        effort: effort.map(str::to_owned),
    };
    let approval = |choices: &[(&str, ModelChoice)]| Request::Approve {
        run: "night".to_owned(),
        digest: scheduler_digest(&fixture),
        choices: choices
            .iter()
            .map(|(task, choice)| ((*task).to_owned(), choice.clone()))
            .collect(),
    };
    let bad = approval(&[("chosen", choice(Some("--tools"), None))]);
    let reply = common::request(&mut scheduler, bad);
    assert!(matches!(
        reply,
        Reply::Error {
            code: ErrorCode::Refused,
            ..
        }
    ));
    let good = approval(&[
        ("fixed", choice(Some("haiku"), Some("high"))),
        ("chosen", choice(Some("haiku"), Some("high"))),
        ("usual", choice(None, None)),
    ]);
    let reply = common::request(&mut scheduler, good);
    assert!(matches!(reply, Reply::Done { .. }), "{reply:?}");
    fixture.finish(&mut scheduler);

    for (id, model, effort) in [
        ("fixed", Some("opus"), Some("high")),
        ("chosen", Some("haiku"), Some("high")),
        ("usual", None, None),
        ("default", Some("sonnet"), Some("low")),
    ] {
        let folder = fixture.attempt(&format!("night/{id}/1"));
        let launch: Launch = files::read_json(&host::launch_file(&folder))
            .unwrap()
            .unwrap();
        let after = |flag: &str| {
            let index = launch.args.iter().position(|text| text == flag)?;
            launch.args.get(index + 1).map(String::as_str)
        };
        assert_eq!(
            (after("--model"), after("--effort")),
            (model, effort),
            "{id}"
        );
    }
}

/// Returns the digest of the run `night`, as any program can read it.
fn scheduler_digest(fixture: &Fixture) -> String {
    let store = ettin::store::Store::open_read_only(&fixture.home.database()).unwrap();
    store.load().unwrap().runs["night"].digest.clone()
}

/// Checks that people can read what an agent said and did, but not its result a second time.
#[test]
fn output_becomes_steps() {
    let did = |action: &str, target: &str| Step::Did {
        action: action.to_owned(),
        target: target.to_owned(),
    };
    let got = |text: &str, failed| Step::Got {
        text: text.to_owned(),
        failed,
    };
    let message = |content: Value| json!({"type": "assistant", "message": {"content": content}});
    let item = |item: Value| json!({"type": "item.completed", "item": item});
    let claude = [
        json!({"type": "system", "subtype": "init"}),
        message(json!([
            {"type": "thinking", "thinking": "hm"},
            {"type": "text", "text": "I **read** it."},
            {"type": "tool_use", "name": "Read", "input": {"file_path": r"C:\Work\code\src\save.rs"}},
        ])),
        message(json!([
            {"type": "tool_result", "content": "1\tlet a;"},
            {"type": "tool_result", "content": [{"type": "text", "text": "no"}], "is_error": true},
        ])),
        message(json!([
            {"type": "tool_use", "name": "mcp__ettin__run_check", "input": {"name": "build"}},
            {"type": "tool_use", "name": "StructuredOutput", "input": {}},
        ])),
    ];
    let codex = [
        json!({"type": "item.started", "item": {"type": "command_execution", "command": "ls"}}),
        item(json!({"type": "agent_message", "text": "I look."})),
        item(
            json!({"type": "command_execution", "aggregated_output": "gone\n", "exit_code": 1,
            "command": r#""C:\shell.exe" -Command "Get-Item a""#}),
        ),
        item(json!({"type": "file_change", "changes": [{"path": r"C:\Work\a.md"}]})),
        item(json!({"type": "agent_message", "text": "{\"status\": \"done\"}"})),
    ];
    let steps = |kind, lines: &[Value]| -> Vec<Step> {
        let adapter = adapter::adapter(kind);
        let lines = lines.iter().map(Value::to_string);
        lines.flat_map(|line| adapter.read_steps(&line)).collect()
    };
    assert_eq!(
        steps(AdapterKind::Claude, &claude),
        [
            Step::Said("I **read** it.".to_owned()),
            did("Read", "src/save.rs"),
            got("1\tlet a;", false),
            got("no", true),
            did("Ran the check", "build"),
        ]
    );
    assert_eq!(
        steps(AdapterKind::Codex, &codex),
        [
            Step::Said("I look.".to_owned()),
            did("Ran", "Get-Item a"),
            got("gone\n", true),
            did("Changed", "Work/a.md"),
        ]
    );
}
