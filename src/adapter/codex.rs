//! The adapter of the Codex command line in its non-interactive mode.

use super::{
    Adapter, CHECK_TIMEOUT, Job, Model, Session, Step, early_end, parse_result, short_path, talk,
};
use crate::host::{self, Exit};
use crate::model::{Access, Ending};
use crate::process;
use jiff::Timestamp;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The package family of the ChatGPT app, which contains Codex.
const APP: &str = "OpenAI.Codex_2p2nqsd0c76g0";

/// The adapter of Codex.
pub(super) struct Codex;

impl Adapter for Codex {
    fn arguments(&self, job: &Job<'_>) -> Vec<String> {
        let writes = |access| access == Access::Write;
        let writable = job
            .spec
            .workspaces
            .iter()
            .any(|workspace| writes(workspace.access));
        let sandbox = if writable {
            "workspace-write"
        } else {
            "read-only"
        };
        let mut arguments: Vec<String> = [
            "exec",
            "--json",
            "--ephemeral",
            "--ignore-user-config",
            "--ignore-rules",
            "--skip-git-repo-check",
            "--color",
            "never",
            "--sandbox",
            sandbox,
            "--config",
            "approval_policy=\"never\"",
            // The other kinds need an administrator or protect less. Without this one Codex fails.
            "--config",
            "windows.sandbox=\"mxc\"",
            "--web-search",
            "disabled",
            "--output-schema",
        ]
        .map(str::to_owned)
        .into();
        arguments.push(host::schema_file(job.folder).display().to_string());
        arguments.extend(["--cd".to_owned(), job.directory.display().to_string()]);
        for folder in job.other_folders(writes) {
            arguments.extend(["--add-dir".to_owned(), folder]);
        }
        if !job.spec.checks.is_empty() {
            // The commands behind this tool are part of the approved plan, so it needs no question.
            // Codex starts it outside of its sandbox, where the checks can do what builds need.
            for setting in [
                format!("command={}", json!(job.ettin)),
                format!("args={}", json!(["tools", job.folder])),
                format!("tool_timeout_sec={}", CHECK_TIMEOUT.as_secs()),
                "required=true".to_owned(),
                "tools.run_check.approval_mode=\"approve\"".to_owned(),
            ] {
                arguments.extend([
                    "--config".to_owned(),
                    format!("mcp_servers.ettin.{setting}"),
                ]);
            }
        }
        if let Some(model) = &job.provider.model {
            arguments.extend(["--model".to_owned(), model.clone()]);
        }
        if let Some(effort) = &job.provider.effort {
            arguments.extend(["--effort".to_owned(), effort.clone()]);
        }
        arguments.push("-".to_owned());
        arguments
    }

    fn preflight(&self, program: &Path) -> Result<(), Ending> {
        let [account, limits] = ask(
            program,
            [
                ("account/read", json!({})),
                ("account/rateLimits/read", Value::Null),
            ],
        )?;
        judge_account(&account, &limits)
    }

    fn is_paid_overage(&self, _line: &str) -> bool {
        // The output never tells. The preflight refuses accounts that could pay at all.
        false
    }

    fn read_session(&self, stream: &str, stderr: &str, exit: &Exit) -> Session {
        let mut message = Value::Null;
        let mut completed = false;
        let mut error = String::new();
        for event in stream
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        {
            match event["type"].as_str() {
                Some("item.completed") if event["item"]["type"] == "agent_message" => {
                    message = event["item"]["text"].clone();
                }
                Some("turn.completed") => completed = true,
                Some("turn.failed") => error = text(&event["error"]["message"]),
                Some("error") => error = text(&event["message"]),
                _ => {}
            }
        }
        let ending = early_end(exit).unwrap_or_else(|| {
            if completed && *exit == Exit::Code(Some(0)) {
                let result = serde_json::from_str(message.as_str().unwrap_or_default());
                return parse_result(&result.unwrap_or_default());
            }
            judge_failure(if error.is_empty() { stderr } else { &error })
        });
        Session {
            ending,
            overage: None,
        }
    }

    fn models(&self, program: &Path) -> Vec<Model> {
        let answer = ask(program, [("model/list", json!({}))]);
        answer.map_or_else(|_| Vec::new(), |[answer]| read_models(&answer))
    }

    fn read_steps(&self, line: &str) -> Vec<Step> {
        let event: Value = serde_json::from_str(line).unwrap_or_default();
        let item = &event["item"];
        if event["type"] != "item.completed" {
            return Vec::new();
        }
        match item["type"].as_str() {
            Some("agent_message") => {
                let message = text(&item["text"]);
                // The last message is the result, which has its own place.
                let is_result =
                    serde_json::from_str::<Value>(&message).is_ok_and(|result| result.is_object());
                if is_result {
                    Vec::new()
                } else {
                    vec![Step::Said(message)]
                }
            }
            Some("command_execution") => {
                let command = text(&item["command"]);
                // Every command goes through the same shell, which tells nothing.
                let inner = command.split_once(" -Command ").map(|(_, inner)| inner);
                vec![
                    Step::did("Ran", inner.unwrap_or(&command).trim_matches('"')),
                    Step::Got {
                        text: text(&item["aggregated_output"]),
                        failed: item["exit_code"].as_i64().is_some_and(|code| code != 0),
                    },
                ]
            }
            Some("file_change") => {
                let changes = item["changes"].as_array().into_iter().flatten();
                changes
                    .map(|change| Step::did("Changed", short_path(&text(&change["path"]))))
                    .collect()
            }
            Some("mcp_tool_call") if item["tool"] == "run_check" => {
                vec![Step::did("Ran the check", text(&item["arguments"]["name"]))]
            }
            Some("mcp_tool_call") => vec![Step::did("Used", text(&item["tool"]))],
            Some("error") => vec![Step::Got {
                text: text(&item["message"]),
                failed: true,
            }],
            _ => Vec::new(),
        }
    }
}

/// Returns where the ChatGPT app keeps Codex. The folder changes with every update of the app.
pub(super) fn usual_program() -> Option<PathBuf> {
    let app = process::package_folder(APP)?;
    Some(app.join("app").join("resources").join("codex.exe"))
}

/// Returns the string inside `value`, or an empty one.
fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// Returns the message in `line` if it answers the request with this number.
fn answer(line: &str, id: u32) -> Option<Value> {
    let message: Value = serde_json::from_str(line).ok()?;
    (message["id"] == id && message.get("method").is_none()).then_some(message)
}

/// Asks `program` the `questions`, each with a method and its parameters, and returns the answers.
/// One that never came is null.
fn ask<const N: usize>(
    program: &Path,
    questions: [(&str, Value); N],
) -> Result<[Value; N], Ending> {
    let client = json!({"name": "ettin", "version": env!("CARGO_PKG_VERSION")});
    let mut requests = vec![
        json!({"id": 0, "method": "initialize", "params": {"clientInfo": client}}),
        json!({"method": "initialized"}),
    ];
    let mut open = Vec::new();
    for (id, (method, parameters)) in (1..).zip(&questions) {
        requests.push(json!({"id": id, "method": method, "params": parameters}));
        open.push(id);
    }
    let input: String = requests.iter().map(|line| format!("{line}\n")).collect();
    let mut answers = [const { Value::Null }; N];
    let ids = open.clone();
    let lines = talk(program, &["app-server"], &input, |line| {
        open.retain(|id| answer(line, *id).is_none());
        open.is_empty()
    })?;
    for (id, own) in ids.into_iter().zip(&mut answers) {
        *own = lines
            .iter()
            .find_map(|line| answer(line, id))
            .unwrap_or_default();
    }
    Ok(answers)
}

/// Returns the models in the answer to `model/list`.
fn read_models(answer: &Value) -> Vec<Model> {
    let models = answer["result"]["data"].as_array();
    let shown = models.into_iter().flatten();
    let shown = shown.filter(|model| model["hidden"] != true);
    shown
        .filter_map(|model| {
            let known = model["supportedReasoningEfforts"].as_array();
            let known = known.into_iter().flatten();
            let known: Vec<&str> = known
                .filter_map(|effort| effort["reasoningEffort"].as_str())
                // Higher ones start agents of their own or never end, which ettin can't watch.
                .filter(|effort| ["low", "medium", "high", "xhigh", "max"].contains(effort))
                .collect();
            Some(Model::new(model["model"].as_str()?, &known))
        })
        .collect()
}

/// Decides whether a session may start, given the answers about the account and its limits.
///
/// Codex spends credits without a word once the plan is used up, so an account that has any is
/// refused. Doubt counts as having some.
fn judge_account(account: &Value, limits: &Value) -> Result<(), Ending> {
    let halt = |reason: &str| {
        Err(Ending::Halt {
            reason: reason.to_owned(),
        })
    };
    let (Some(account), Some(limits)) = (account.get("result"), limits.get("result")) else {
        let problem = [account, limits].map(|answer| text(&answer["error"]["message"]));
        return Err(Ending::Transient {
            detail: format!(
                "Codex did not tell its limits. {}",
                problem.join(" ").trim()
            ),
        });
    };
    match account["account"]["type"].as_str() {
        Some("chatgpt") => {}
        None => return halt("sign-in failed, Codex is signed out"),
        Some(_) => {
            return halt(
                "Codex is not signed in with a ChatGPT plan, so its work would be charged",
            );
        }
    }
    let limits = &limits["rateLimits"];
    let credits = &limits["credits"];
    if credits["hasCredits"] != false || credits["unlimited"] != false {
        return halt(
            "the ChatGPT account has credits, or doesn't say. Codex would spend them after the plan \
            limit without asking",
        );
    }
    let windows = [&limits["primary"], &limits["secondary"]];
    let full = windows.into_iter().filter(|window| {
        window["usedPercent"]
            .as_i64()
            .is_some_and(|used| used >= 100)
    });
    let resets = full.map(|window| {
        window["resetsAt"]
            .as_i64()
            .and_then(|second| Timestamp::from_second(second).ok())
    });
    // Both windows have to be open again, so the later reset counts.
    match resets.max() {
        Some(resets_at) => Err(Ending::Quota { resets_at }),
        None if !limits["rateLimitReachedType"].is_null() => Err(Ending::Quota { resets_at: None }),
        None => Ok(()),
    }
}

/// Returns what a failed session means. Codex only describes failures in words.
fn judge_failure(message: &str) -> Ending {
    let detail = message.trim().to_owned();
    let lower = message.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    if has(&[
        "usage limit",
        "spend cap",
        "out of credits",
        "quota exceeded",
    ]) {
        // The message has the time only as prose. The next preflight finds the exact one.
        Ending::Quota { resets_at: None }
    } else if has(&[
        "401 unauthorized",
        "403 forbidden",
        "log in",
        "sign in",
        "refresh token",
    ]) {
        Ending::Halt {
            reason: format!("sign-in failed, {detail}"),
        }
    } else if has(&[
        "at capacity",
        "high demand",
        "rate limit exceeded",
        "stream disconnected",
        "retry limit",
        "timed out",
        "connection failed",
        "error while reading the server response",
        "unexpected status 5",
        "unexpected status 429",
    ]) {
        Ending::Transient { detail }
    } else {
        Ending::Crash {
            detail: format!("The session ended without a result. {detail}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::tests::{job, result};

    /// Checks that hidden models and efforts that never end are left out.
    #[test]
    fn models_are_read() {
        let effort = |name: &str| json!({"reasoningEffort": name});
        let model = |name: &str, hidden: bool| {
            let efforts = [effort("low"), effort("max"), effort("persistent")];
            json!({"model": name, "hidden": hidden, "supportedReasoningEfforts": efforts})
        };
        let answer = json!({"result": {"data": [model("new", false), model("old", true)]}});
        assert_eq!(read_models(&answer), [Model::new("new", &["low", "max"])]);
        assert!(read_models(&Value::Null).is_empty());
    }

    /// Reads a session that ended with this code.
    fn read(lines: &[Value], code: i32) -> Ending {
        let stream: String = lines.iter().map(|line| format!("{line}\n")).collect();
        Codex
            .read_session(&stream, "", &Exit::Code(Some(code)))
            .ending
    }

    /// Returns the event of a finished message with this text.
    fn message(text: &str) -> Value {
        json!({"type": "item.completed", "item": {"id": "item_1", "type": "agent_message", "text": text}})
    }

    /// Checks that the last message counts, and only after a completed turn.
    #[test]
    fn the_last_message_is_the_result() {
        let final_text = serde_json::to_string(&result()).unwrap();
        let done =
            json!({"type": "turn.completed", "usage": {"input_tokens": 1, "output_tokens": 1}});
        // Codex reports a lost connection as an error event, even if it recovers.
        let reconnect = json!({"type": "error", "message": "Reconnecting... 1/5"});
        let lines = [message("Working."), reconnect, message(&final_text), done];
        assert_eq!(read(&lines, 0), Ending::Report(Box::new(result())));
        assert!(matches!(read(&lines[..3], 0), Ending::Crash { .. }));
        assert!(matches!(read(&lines, 1), Ending::Crash { .. }));
        let prose = [message("Done."), lines[3].clone()];
        assert!(matches!(read(&prose, 0), Ending::Crash { .. }));
    }

    /// Checks the messages that Codex builds for each kind of failure.
    #[test]
    fn failures_are_told_apart() {
        let failed = |text: &str| {
            read(
                &[json!({"type": "turn.failed", "error": {"message": text}})],
                1,
            )
        };
        assert_eq!(
            failed(
                "You\u{2019}ve hit your usage limit. Visit https://chatgpt.com/settings/usage to purchase more credits or try again at 3:45 PM."
            ),
            Ending::Quota { resets_at: None }
        );
        assert!(matches!(
            failed("unexpected status 401 Unauthorized: Unknown error, url: https://example.com"),
            Ending::Halt { .. }
        ));
        for text in [
            "Selected model is at capacity. Please try a different model.",
            "exceeded retry limit, last status: 429 Too Many Requests",
            "stream disconnected before completion: closed",
        ] {
            assert!(matches!(failed(text), Ending::Transient { .. }), "{text}");
        }
        assert!(matches!(
            failed("Fatal error: no idea"),
            Ending::Crash { .. }
        ));
    }

    /// Checks that nothing starts on an account that could pay, is signed out or is used up.
    #[test]
    fn accounts_are_checked_first() {
        let plan = json!({"id": 2, "result": {"account": {"type": "chatgpt", "planType": "plus"}}});
        let limits = |first: i64, second: i64, credits: Value| {
            json!({"id": 3, "result": {"rateLimits": {
                "primary": {"usedPercent": first, "resetsAt": 1_798_048_174},
                "secondary": {"usedPercent": second, "resetsAt": 1_798_557_659},
                "credits": credits, "rateLimitReachedType": null}}})
        };
        let none = json!({"hasCredits": false, "unlimited": false, "balance": "0"});
        assert_eq!(judge_account(&plan, &limits(66, 54, none.clone())), Ok(()));
        let later = Timestamp::from_second(1_798_557_659).ok();
        assert_eq!(
            judge_account(&plan, &limits(100, 100, none.clone())),
            Err(Ending::Quota { resets_at: later })
        );
        for credits in [
            json!({"hasCredits": true, "unlimited": false}),
            json!({"hasCredits": false, "unlimited": true}),
            Value::Null,
        ] {
            assert!(matches!(
                judge_account(&plan, &limits(1, 1, credits)),
                Err(Ending::Halt { .. })
            ));
        }
        for account in [json!(null), json!({"type": "apiKey"})] {
            let account = json!({"id": 2, "result": {"account": account}});
            assert!(matches!(
                judge_account(&account, &limits(1, 1, none.clone())),
                Err(Ending::Halt { .. })
            ));
        }
        let error = json!({"id": 3, "error": {"message": "offline"}});
        assert!(matches!(
            judge_account(&plan, &error),
            Err(Ending::Transient { .. })
        ));
    }

    /// Checks that the sandbox only opens the folders that the plan allows.
    #[test]
    fn access_follows_the_plan() {
        let arguments = job(
            &["C:\\Work\\code", "C:\\Work\\tools"],
            &["C:\\Work\\docs"],
            true,
            |job| Codex.arguments(job),
        );
        let text = arguments.join(" ");
        assert!(text.contains("--sandbox workspace-write"), "{text}");
        assert!(text.contains("--cd C:\\Work\\code --add-dir C:\\Work\\tools --config"));
        assert!(!text.contains("docs"));
        assert!(text.contains(r#"mcp_servers.ettin.args=["tools","C:\\Home\\a"]"#));

        let text = job(&[], &["C:\\Work\\docs"], false, |job| Codex.arguments(job)).join(" ");
        assert!(text.contains("--sandbox read-only") && !text.contains("mcp_servers"));
    }
}
