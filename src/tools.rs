//! The tool server that agents call to run the checks of their task.
//!
//! It speaks the Model Context Protocol on its standard streams, which every supported agent
//! understands. It only passes requests on to the host of the attempt, which runs the checks. So an
//! agent can ask for evidence without being able to write any.

use crate::evidence;
use crate::files;
use crate::host::{self, Launch};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::Path;

/// The most output of a check that the agent sees.
const OUTPUT_LIMIT: u64 = 16 * 1024;

/// The protocol version that is offered if the agent doesn't name one.
const PROTOCOL: &str = "2025-06-18";

/// Answers the agent of the attempt in `folder` until it closes the connection.
///
/// # Errors
///
/// Returns an error if the attempt can't be read or the connection breaks.
pub fn serve(folder: &Path, input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let launch: Launch = files::read_json(&host::launch_file(folder))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the attempt has no launch file"))?;
    for line in input.lines() {
        let Ok(message) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        // Messages without an ID are notifications, which get no answer.
        let Some(id) = message.get("id") else {
            continue;
        };
        let mut reply = match message["method"].as_str() {
            Some("initialize") => json!({"result": {
                "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "ettin", "version": env!("CARGO_PKG_VERSION")},
            }}),
            Some("ping") => json!({"result": {}}),
            Some("tools/list") => json!({"result": {"tools": [describe(&launch)]}}),
            Some("tools/call") if message["params"]["name"] == "run_check" => {
                let name = message["params"]["arguments"]["name"].as_str();
                json!({"result": run_check(folder, name.unwrap_or_default())})
            }
            _ => json!({"error": {"code": -32601, "message": "unknown method or tool"}}),
        };
        reply["jsonrpc"] = "2.0".into();
        reply["id"] = id.clone();
        writeln!(output, "{reply}")?;
        output.flush()?;
    }
    Ok(())
}

/// Returns the description of the only tool.
fn describe(launch: &Launch) -> Value {
    let names: Vec<&String> = launch.checks.keys().collect();
    json!({
        "name": "run_check",
        "description": "Runs a check of this task on the current files and returns its output. It can \
            take long. Only checks that pass after your last edit count.",
        "inputSchema": {
            "type": "object",
            "properties": {"name": {"type": "string", "enum": names}},
            "required": ["name"],
            "additionalProperties": false,
        },
    })
}

/// Has the check called `name` run and returns what the agent should know about it.
fn run_check(folder: &Path, name: &str) -> Value {
    let (text, failed) = match evidence::request_check(folder, name) {
        Ok((record, log)) => {
            let word = if record.success { "passed" } else { "failed" };
            let output = files::tail(&log, OUTPUT_LIMIT)
                .unwrap_or_else(|error| format!("The output can't be read: {error}."));
            (format!("The check '{name}' {word}.\n\n{output}"), false)
        }
        Err(error) => (format!("The check could not run: {error}."), true),
    };
    json!({"content": [{"type": "text", "text": text}], "isError": failed})
}
