//! The adapter of Claude Code in its non-interactive mode.

use super::{
    Adapter, CHECK_TIMEOUT, Job, Model, Session, Step, early_end, parse_result, schema, short_path,
    talk,
};
use crate::host::Exit;
use crate::model::{Access, Ending};
use jiff::Timestamp;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The adapter of Claude Code.
pub(super) struct Claude;

impl Adapter for Claude {
    fn arguments(&self, job: &Job<'_>) -> Vec<String> {
        let mut tools = "Read,Glob,Grep".to_owned();
        let mut allowed = Vec::new();
        for workspace in &job.spec.workspaces {
            if workspace.access == Access::Write {
                allowed.push(format!("Edit({}/**)", rule_path(&workspace.path)));
            }
        }
        if !allowed.is_empty() {
            tools.push_str(",Edit,Write");
        }
        let mut servers = json!({});
        if !job.spec.checks.is_empty() {
            allowed.push("mcp__ettin__run_check".to_owned());
            servers = json!({ "ettin": {
                "type": "stdio",
                "command": job.ettin,
                "args": ["tools", job.folder],
                "timeout": CHECK_TIMEOUT.as_millis(),
            }});
        }
        // There is no shell. Its permission rules can't keep an agent out of other folders.
        let mut arguments: Vec<String> = [
            "--print",
            "--restricted",
            "--strict-mcp-config",
            "--no-chrome",
            "--disable-slash-commands",
            "--no-session-persistence",
            "--permission-mode",
            "dontAsk",
            "--permission-prompts",
            "none",
            "--output-format",
            "stream-json",
            "--verbose",
            "--tools",
            &tools,
            "--mcp-config",
            &json!({ "mcpServers": servers }).to_string(),
            "--json-schema",
            &schema(job.spec).to_string(),
        ]
        .map(str::to_owned)
        .into();
        if let Some(model) = &job.provider.model {
            arguments.extend(["--model".to_owned(), model.clone()]);
        }
        if let Some(effort) = &job.provider.effort {
            arguments.extend(["--effort".to_owned(), effort.clone()]);
        }
        if !allowed.is_empty() {
            arguments.push("--allowedTools".to_owned());
            arguments.extend(allowed);
        }
        let others = job.other_folders(|_| true);
        if !others.is_empty() {
            arguments.push("--add-dir".to_owned());
            arguments.extend(others);
        }
        arguments
    }

    fn preflight(&self, program: &Path) -> Result<(), Ending> {
        let lines = talk(program, &["auth", "status"], "", |_| false)?;
        judge_login(&lines.join("\n"))
    }

    fn is_paid_overage(&self, line: &str) -> bool {
        line.contains("rate_limit_event")
            && serde_json::from_str::<Value>(line)
                .is_ok_and(|event| event["rate_limit_info"]["isUsingOverage"] == true)
    }

    fn read_session(&self, stream: &str, stderr: &str, exit: &Exit) -> Session {
        let mut limit = Value::Null;
        let mut last = Value::Null;
        let mut error = String::new();
        let mut overage = None;
        for event in stream
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        {
            match event["type"].as_str() {
                Some("rate_limit_event") => {
                    limit = event["rate_limit_info"].clone();
                    if limit["isUsingOverage"] == true {
                        overage = Some(reset_time(&limit));
                    }
                }
                Some("assistant") => {
                    error = event["error"].as_str().unwrap_or_default().to_owned();
                }
                Some("result") => last = event,
                _ => {}
            }
        }
        let ending = early_end(exit).unwrap_or_else(|| {
            if last["is_error"] == false && *exit == Exit::Code(Some(0)) {
                return parse_result(&last["structured_output"]);
            }
            let text = match &last["result"] {
                Value::String(text) => format!("{text} {stderr}"),
                _ => format!("{} {stderr}", last["errors"]),
            };
            judge_failure(&error, &last["api_error_status"], &limit, text.trim())
        });
        Session { ending, overage }
    }

    fn models(&self, _program: &Path) -> Vec<Model> {
        // The program can't list them, but these names always mean the latest version.
        let efforts = ["low", "medium", "high", "xhigh", "max"];
        ["fable", "opus", "sonnet", "haiku"]
            .map(|name| Model::new(name, &efforts))
            .into()
    }

    fn read_steps(&self, line: &str) -> Vec<Step> {
        let event: Value = serde_json::from_str(line).unwrap_or_default();
        let parts = event["message"]["content"].as_array();
        parts.into_iter().flatten().filter_map(read_part).collect()
    }
}

/// Returns what one part of a message says, or nothing for thoughts and the final result.
fn read_part(part: &Value) -> Option<Step> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    match part["type"].as_str()? {
        "text" => Some(Step::Said(text(&part["text"]))),
        "tool_use" => {
            let input = &part["input"];
            let file = short_path(&text(&input["file_path"]));
            Some(match part["name"].as_str()? {
                "StructuredOutput" => return None,
                "Read" => Step::did("Read", file),
                "Edit" => Step::did("Changed", file),
                "Write" => Step::did("Wrote", file),
                "Glob" | "Grep" => Step::did("Looked for", text(&input["pattern"])),
                "mcp__ettin__run_check" => Step::did("Ran the check", text(&input["name"])),
                other => Step::did("Used", other),
            })
        }
        "tool_result" => {
            let content = &part["content"];
            let parts = content.as_array().into_iter().flatten();
            let parts: Vec<String> = parts.map(|part| text(&part["text"])).collect();
            let answer = text(content) + &parts.join("\n");
            // This only confirms the result, which has its own place.
            if answer.starts_with("Structured output provided") {
                return None;
            }
            Some(Step::Got {
                text: answer,
                failed: part["is_error"] == true,
            })
        }
        _ => None,
    }
}

/// Returns where the installer of Claude Code puts the program.
pub(super) fn usual_program() -> Option<PathBuf> {
    let user = PathBuf::from(std::env::var_os("USERPROFILE")?);
    Some(user.join(".local").join("bin").join("claude.exe"))
}

/// Returns `path` the way permission rules spell absolute paths, like `//c/Projects/Example`.
fn rule_path(path: &Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    match text.split_once(':') {
        Some((drive, rest)) => format!("//{}{rest}", drive.to_ascii_lowercase()),
        None => text,
    }
}

/// Returns when the limit described by `info` resets.
fn reset_time(info: &Value) -> Option<Timestamp> {
    Timestamp::from_second(info["resetsAt"].as_i64()?).ok()
}

/// Refuses everything but a subscription sign-in, given the output of `claude auth status`.
fn judge_login(output: &str) -> Result<(), Ending> {
    let Ok(login) = serde_json::from_str::<Value>(output) else {
        return Err(Ending::NeverStarted {
            detail: "Claude Code gave no readable sign-in status.".to_owned(),
        });
    };
    let reason = if login["loggedIn"] != true {
        "sign-in failed, Claude Code is signed out"
    } else if login["authMethod"] != "claude.ai" || login["apiProvider"] != "firstParty" {
        "Claude Code is not signed in with a subscription, so its work would be charged"
    } else {
        return Ok(());
    };
    Err(Ending::Halt {
        reason: reason.to_owned(),
    })
}

/// Returns what a failed session means, given the error name of the last message, the HTTP status, the
/// last usage limit event and the text for people.
fn judge_failure(error: &str, status: &Value, limit: &Value, text: &str) -> Ending {
    let detail = text.to_owned();
    if limit["status"] == "rejected" || error == "rate_limit" {
        return Ending::Quota {
            resets_at: reset_time(limit),
        };
    }
    match (error, status.as_u64()) {
        (
            "authentication_failed"
            | "oauth_org_not_allowed"
            | "account_on_hold"
            | "billing_error"
            | "cloud_credential_error",
            _,
        )
        | (_, Some(401 | 403)) => Ending::Halt {
            reason: format!("sign-in failed, {detail}"),
        },
        ("overloaded" | "server_error", _) | (_, Some(429 | 500..)) => Ending::Transient { detail },
        _ => Ending::Crash {
            detail: format!("The session ended without a result. {detail}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::tests::{job, result};

    /// A usage event as Claude Code 2.1.357 wrote it, with `$` in place of the changing parts.
    const LIMIT: &str = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"$S","resetsAt":1798007400,"rateLimitType":"five_hour","overageStatus":"rejected","overageDisabledReason":"out_of_credits","isUsingOverage":$O,"unifiedWindows":{"five_hour":{"utilization":0.07,"resetsAt":1798007400,"status":"allowed"}}}}"#;

    /// Returns a usage event with this status.
    fn limit(status: &str, overage: bool) -> String {
        LIMIT
            .replace("$S", status)
            .replace("$O", &overage.to_string())
    }

    /// Reads a session that ended with this code.
    fn read(lines: &[&str], code: i32) -> Session {
        Claude.read_session(&lines.join("\n"), "", &Exit::Code(Some(code)))
    }

    /// Checks that a finished session is only a report if everything about it is fine.
    #[test]
    fn reports_need_a_clean_end() {
        let event = |error: bool| {
            json!({"type": "result", "subtype": "success", "is_error": error, "result": "Done.",
                "terminal_reason": "completed", "structured_output": result()})
            .to_string()
        };
        let good = read(&[&limit("allowed", false), &event(false)], 0);
        assert_eq!(good.ending, Ending::Report(Box::new(result())));
        assert_eq!(good.overage, None);
        for (lines, code) in [(event(false), 1), (event(true), 0), (String::new(), 0)] {
            assert!(matches!(read(&[&lines], code).ending, Ending::Crash { .. }));
        }
        let unstructured = r#"{"type":"result","is_error":false,"result":"Hello."}"#;
        assert!(matches!(
            read(&[unstructured], 0).ending,
            Ending::Crash { .. }
        ));
    }

    /// Checks the meaning of every kind of failure.
    #[test]
    fn failures_are_told_apart() {
        let failed = |error: &str, status: Option<u16>| {
            let message = json!({"type": "assistant", "error": error, "message": {}}).to_string();
            let last = json!({"type": "result", "subtype": "success", "is_error": true,
                "api_error_status": status, "result": "Something."});
            read(&[&limit("allowed", false), &message, &last.to_string()], 1).ending
        };
        let reset = Timestamp::from_second(1_798_007_400).unwrap();
        assert!(matches!(
            failed("rate_limit", Some(429)),
            Ending::Quota { resets_at: Some(at) } if at == reset
        ));
        assert!(matches!(
            failed("authentication_failed", Some(401)),
            Ending::Halt { .. }
        ));
        assert!(matches!(failed("billing_error", None), Ending::Halt { .. }));
        assert!(matches!(
            failed("server_error", Some(529)),
            Ending::Transient { .. }
        ));
        assert!(matches!(
            failed("invalid_request", Some(400)),
            Ending::Crash { .. }
        ));
        let rejected = r#"{"type":"result","is_error":true,"result":"Limit."}"#;
        assert!(matches!(
            read(&[&limit("rejected", false), rejected], 1).ending,
            Ending::Quota { .. }
        ));
    }

    /// Checks that paid usage is noticed, but not merely the possibility of it.
    #[test]
    fn overage_is_noticed() {
        assert!(Claude.is_paid_overage(&limit("allowed", true)));
        assert!(!Claude.is_paid_overage(&limit("allowed", false)));
        assert!(read(&[&limit("allowed", true)], 1).overage.is_some());
    }

    /// Checks that only a subscription is accepted.
    #[test]
    fn only_subscriptions_are_used() {
        let login = |on: bool, method: &str| {
            judge_login(
                &json!({"loggedIn": on, "authMethod": method, "apiProvider": "firstParty"})
                    .to_string(),
            )
        };
        assert_eq!(login(true, "claude.ai"), Ok(()));
        assert!(matches!(login(false, "none"), Err(Ending::Halt { .. })));
        assert!(matches!(login(true, "api_key"), Err(Ending::Halt { .. })));
        assert!(matches!(
            judge_login("oops"),
            Err(Ending::NeverStarted { .. })
        ));
    }

    /// Checks that editing is limited to the folders that the plan allows.
    #[test]
    fn access_follows_the_plan() {
        let arguments = job(&["C:\\Work\\code"], &["C:\\Work\\docs"], true, |job| {
            Claude.arguments(job)
        });
        let after = |flag: &str| {
            let index = arguments.iter().position(|text| text == flag).unwrap();
            arguments[index + 1].as_str()
        };
        assert_eq!(after("--tools"), "Read,Glob,Grep,Edit,Write");
        assert_eq!(after("--allowedTools"), "Edit(//c/Work/code/**)");
        assert_eq!(after("Edit(//c/Work/code/**)"), "mcp__ettin__run_check");
        assert_eq!(after("--add-dir"), "C:\\Work\\docs");
        assert!(after("--mcp-config").contains("\"tools\""));

        let arguments = job(&[], &["C:\\Work\\docs"], false, |job| Claude.arguments(job));
        assert!(arguments.contains(&"Read,Glob,Grep".to_owned()));
        assert!(
            !arguments.iter().any(|text| text.contains("Edit")
                || text == "--allowedTools"
                || text == "--add-dir")
        );
    }
}
