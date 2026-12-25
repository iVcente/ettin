//! Views of the state for people and controllers, and the prompt for agents.

use crate::clock::local;
use crate::engine;
use crate::ipc::{ErrorCode, Reply, Request};
use crate::model::{
    Attempt, FailureKind, Phase, Run, RunControl, Severity, State, Task, TaskStatus, WorkerResult,
};
use crate::snapshot;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt::{self, Write};

/// A run as clients see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunView {
    /// The ID.
    pub id: String,
    /// The project.
    pub project: String,
    /// The description.
    pub title: String,
    /// The digest of the plan.
    pub digest: String,
    /// Who submitted it.
    pub submitted_by: String,
    /// When it was approved.
    pub approved_at: Option<Timestamp>,
    /// Whether new attempts may start.
    pub control: RunControl,
    /// Where it stands as a whole.
    pub stage: Stage,
    /// The tasks.
    pub tasks: Vec<TaskView>,
}

/// Where a run stands as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    /// Nobody approved it yet.
    Unapproved,
    /// An agent works on it.
    Working,
    /// Nothing works on it now, but it goes on by itself.
    Waiting,
    /// Nothing new starts until someone resumes it.
    Paused,
    /// A task ended without success, so someone has to look.
    NeedsAttention,
    /// Every task is done.
    Done,
    /// It was given up.
    Cancelled,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unapproved => "needs approval",
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Paused => "paused",
            Self::NeedsAttention => "needs attention",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        })
    }
}

/// Returns where `run` stands as a whole.
pub fn stage(run: &Run) -> Stage {
    let any = |status| run.tasks.iter().any(|task| task.status == status);
    if run.is_done() {
        Stage::Done
    } else if run.control == RunControl::Cancelled {
        Stage::Cancelled
    } else if run.approved_at.is_none() {
        Stage::Unapproved
    } else if any(TaskStatus::Active) {
        Stage::Working
    } else if any(TaskStatus::Partial) || any(TaskStatus::Blocked) {
        Stage::NeedsAttention
    } else if run.control == RunControl::Paused {
        Stage::Paused
    } else {
        Stage::Waiting
    }
}

/// A task as clients see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskView {
    /// The ID.
    pub id: String,
    /// The provider.
    pub provider: String,
    /// Where it stands.
    pub status: TaskStatus,
    /// Why a pending task isn't running.
    pub waiting: Option<String>,
    /// The number of attempts.
    pub attempts: u32,
    /// The latest news.
    pub outcome: String,
}

/// Returns the view of `run` at `now`.
pub fn view(state: &State, run: &Run, now: Timestamp) -> RunView {
    let task_view = |task: &Task| TaskView {
        id: task.spec.id.clone(),
        provider: task.spec.provider.clone(),
        status: task.status,
        waiting: (task.status == TaskStatus::Pending)
            .then(|| engine::waiting_reason(state, run, task, now))
            .flatten()
            .map(|wait| wait.to_string()),
        attempts: task.attempts,
        outcome: task.outcome.clone(),
    };
    RunView {
        id: run.id.clone(),
        project: run.project.clone(),
        title: run.title.clone(),
        digest: run.digest.clone(),
        submitted_by: run.submitted_by.clone(),
        approved_at: run.approved_at,
        control: run.control,
        stage: stage(run),
        tasks: run.tasks.iter().map(task_view).collect(),
    }
}

/// Answers requests that only read. Returns `None` for all others.
///
/// It needs nothing but the state, so clients can use it while no scheduler is running.
pub fn answer(state: &State, request: &Request, now: Timestamp) -> Option<Reply> {
    let missing = |what: &str, id: &str| {
        Reply::error(ErrorCode::NotFound, format!("there is no {what} '{id}'"))
    };
    Some(match request {
        Request::List => Reply::Runs {
            runs: state
                .runs
                .values()
                .map(|run| view(state, run, now))
                .collect(),
        },
        Request::Show { run } => match state.runs.get(run) {
            Some(run) => Reply::Run {
                run: view(state, run, now),
            },
            None => missing("run", run),
        },
        Request::Report { run } => match state.runs.get(run) {
            Some(run) => Reply::Report {
                text: render(state, run, now),
            },
            None => missing("run", run),
        },
        Request::Attempt { id } => match state.attempts.get(id) {
            Some(attempt) => Reply::Attempt {
                attempt: Box::new(attempt.clone()),
            },
            None => missing("attempt", id),
        },
        _ => return None,
    })
}

/// Returns one sentence for every task or provider that differs between two states.
pub fn changes(before: &State, after: &State) -> Vec<String> {
    let mut lines = Vec::new();
    for run in after.runs.values() {
        let old = before.runs.get(&run.id);
        match old {
            None => {
                let start = if run.automatic {
                    " and approved automatically"
                } else {
                    ""
                };
                lines.push(format!(
                    "Run {} was submitted by {}{start}.",
                    run.id, run.submitted_by
                ));
            }
            Some(old) if old.approved_at != run.approved_at => {
                lines.push(format!("Run {} was approved.", run.id))
            }
            Some(old) if old.control != run.control => {
                let word = match run.control {
                    RunControl::Paused => "paused",
                    RunControl::Active => "resumed",
                    RunControl::Cancelled => "cancelled",
                };
                lines.push(format!("Run {} was {word}.", run.id));
            }
            Some(_) => {}
        }
        for task in &run.tasks {
            let same = |old: &Task| (old.status, &old.outcome) == (task.status, &task.outcome);
            if old
                .and_then(|old| old.task(&task.spec.id))
                .is_some_and(|old| !same(old))
            {
                lines.push(format!(
                    "{}/{} is {}. {}",
                    run.id, task.spec.id, task.status, task.outcome
                ));
            }
        }
    }
    for (name, provider) in &after.providers {
        if provider.halted.is_some()
            && before
                .providers
                .get(name)
                .and_then(|old| old.halted.as_ref())
                .is_none()
        {
            lines.push(format!("Provider {name} was halted."));
        }
    }
    lines
}

/// Returns the finished attempts of `run` with their results, in the order they ended.
fn finished<'a>(
    state: &'a State,
    run: &Run,
) -> Vec<(&'a Attempt, Timestamp, Option<&'a WorkerResult>, &'a str)> {
    let own = state
        .attempts
        .values()
        .filter(|attempt| attempt.run == run.id);
    let mut list: Vec<_> = own
        .filter_map(|attempt| match &attempt.phase {
            Phase::Finished {
                at,
                verdict,
                result,
                ..
            } => Some((attempt, *at, result.as_ref(), verdict.as_str())),
            _ => None,
        })
        .collect();
    list.sort_by_key(|(attempt, at, ..)| (*at, attempt.number));
    list
}

/// Returns the last reported result of the task called `id`.
fn latest_result<'a>(state: &'a State, run: &Run, id: &str) -> Option<&'a WorkerResult> {
    let results = finished(state, run)
        .into_iter()
        .filter(|(attempt, ..)| attempt.task == id);
    results.filter_map(|(_, _, result, _)| result).next_back()
}

/// Returns `text` in a form that fits into a Markdown table cell.
fn cell(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('|', "/")
}

/// Returns the morning report of `run` as Markdown.
pub fn render(state: &State, run: &Run, now: Timestamp) -> String {
    let view = view(state, run, now);
    let count = |status| {
        run.tasks
            .iter()
            .filter(|task| task.status == status)
            .count()
    };
    let mut text = format!("# {}\n\n", run.title);
    let mut line = |content: String| {
        // Writing to a String can't fail.
        let _ = writeln!(text, "{content}");
    };
    line(format!(
        "Run `{}` of project `{}`, as of {}.\n",
        run.id,
        run.project,
        local(now)
    ));
    line(format!(
        "**{} of {} tasks done**, {} active, {} pending, {} need attention.\n",
        count(TaskStatus::Done),
        run.tasks.len(),
        count(TaskStatus::Active),
        count(TaskStatus::Pending),
        count(TaskStatus::Partial) + count(TaskStatus::Blocked),
    ));
    if !run.after.is_empty() {
        line(format!("Starts after {}.\n", run.after.join(", ")));
    }
    if let Some(at) = run.start_at {
        line(format!("Starts at {} or later.\n", local(at)));
    }
    if run.parallel {
        line("Runs at the same time as others.\n".to_owned());
    }
    if run.automatic {
        line("Approved automatically, because the project is set up that way.\n".to_owned());
    }
    if run.control == RunControl::Cancelled {
        line("Cancelled, so nothing of it starts again.\n".to_owned());
    }
    match (run.approved_at, run.deadline()) {
        (None, _) => line("Not approved yet, so nothing has started.\n".to_owned()),
        (Some(at), None) => {
            let window = run.window_hours.map_or(String::new(), |hours| {
                format!(", new work may start for {hours} hours once it begins")
            });
            line(format!("Approved {}{window}.\n", local(at)));
        }
        (Some(at), Some(end)) => line(format!(
            "Approved {}, new work may start until {}.\n",
            local(at),
            local(end)
        )),
    }
    line(
        "| Task | Provider | Model | Status | Attempts | Latest |\n|---|---|---|---|---|---|"
            .to_owned(),
    );
    for task in &view.tasks {
        let choice = run.task(&task.id).map(|task| task.choice.to_string());
        let choice = choice.unwrap_or_default();
        let news = match &task.waiting {
            Some(waiting) => format!("{} Now: {waiting}.", task.outcome),
            None => task.outcome.clone(),
        };
        line(format!(
            "| {} | {} | {} | {} | {} | {} |",
            task.id,
            task.provider,
            choice,
            task.status,
            task.attempts,
            cell(&news)
        ));
    }
    let mut findings = Vec::new();
    let mut decisions = Vec::new();
    for task in &run.tasks {
        let Some(result) = latest_result(state, run, &task.spec.id) else {
            continue;
        };
        for finding in &result.findings {
            let weight = if finding.severity == Severity::Blocking {
                "blocking"
            } else {
                "minor"
            };
            let decide = if finding.kind == FailureKind::Decision {
                ", needs a decision"
            } else {
                ""
            };
            findings.push(format!(
                "- {} ({weight}{decide}): {}",
                task.spec.id, finding.description
            ));
        }
        decisions.extend(
            result
                .decisions_needed
                .iter()
                .map(|decision| format!("- {}: {decision}", task.spec.id)),
        );
    }
    let providers = state.providers.iter().filter_map(|(name, provider)| {
        match (&provider.halted, provider.paused_until) {
            (Some(reason), _) => Some(format!("- {name} needs attention: {reason}")),
            (None, Some(until)) if until > now => Some(format!(
                "- {name} waits for its usage limit until {}",
                local(until)
            )),
            _ => None,
        }
    });
    let history = finished(state, run)
        .into_iter()
        .map(|(attempt, at, _, verdict)| {
            format!("- {} `{}` {}", local(at), attempt.id(), cell(verdict))
        });
    let sections = [
        ("Decisions needed", decisions),
        ("Open findings", findings),
        ("Providers", providers.collect()),
        ("History", history.collect()),
    ];
    for (title, lines) in sections {
        if !lines.is_empty() {
            line(format!("\n## {title}\n\n{}", lines.join("\n")));
        }
    }
    text
}

/// Tells an agent which other runs change the same folders as `task`, or as the work it reviews.
fn describe_neighbors(state: &State, run: &Run, task: &Task) -> String {
    let own = format!("{}/{}", run.id, task.spec.id);
    let reviewed = task.spec.reviews.as_ref().map(|name| {
        if name.contains('/') {
            name.clone()
        } else {
            format!("{}/{name}", run.id)
        }
    });
    let concerned = |attempt: &&Attempt| {
        let name = format!("{}/{}", attempt.run, attempt.task);
        // Earlier attempts of the reviewed work left their files behind too.
        (name == own && attempt.is_open()) || Some(name) == reviewed
    };
    let attempts = state.attempts.values().filter(concerned);
    let runs = attempts.flat_map(|attempt| engine::neighbors(state, attempt).into_keys());
    let runs: BTreeSet<String> = runs.filter(|other| *other != run.id).collect();
    if runs.is_empty() {
        return String::new();
    }
    let title = |id: &String| state.runs.get(id).map(|run| format!("- {}", run.title));
    let titles: Vec<String> = runs.iter().filter_map(title).collect();
    let mut text = format!(
        "The user lets these handoffs change the same folders at the same time:\n\n{}\n\nChanges that \
        don't belong to your task are theirs, even if they look unfinished. Don't undo or fix them. Read \
        a file again right before you edit it, and keep edits small.",
        titles.join("\n")
    );
    if reviewed.is_some() {
        text.push_str(
            " Judge only the work that you review. A problem in the work of another handoff is `minor`, \
            and the description says whose it is.",
        );
    }
    text
}

/// Returns the instructions for a fresh agent that works on `task`.
///
/// It only contains the brief, what the task depends on and what the previous attempt left behind.
pub fn prompt(state: &State, run: &Run, task: &Task) -> String {
    let spec = &task.spec;
    let mut parts = vec![format!("# Task {}\n\n{}", spec.id, spec.brief)];
    let list = |items: Vec<String>| {
        items
            .iter()
            .map(|item| format!("- {item}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut section = |title: &str, body: String| {
        if !body.is_empty() {
            parts.push(format!("# {title}\n\n{body}"));
        }
    };
    let workspace = |workspace: &crate::model::Workspace| {
        let access = if workspace.access == crate::model::Access::Read {
            "read only"
        } else {
            "may be edited"
        };
        format!(
            "{}: {} ({access})",
            workspace.name,
            workspace.path.display()
        )
    };
    section(
        "Workspaces",
        list(spec.workspaces.iter().map(workspace).collect()),
    );
    if !task.directions.is_empty() {
        let rule = "This was decided after the task was written. Where they differ, it counts more than \
            the task, and later entries count more than earlier ones.";
        let directions = list(task.directions.clone());
        section("Decided since then", format!("{rule}\n\n{directions}"));
    }
    section("Acceptance criteria", list(spec.criteria.clone()));
    if let Some(reviewed) = &spec.reviews {
        let rule = format!(
            "This task reviews the work of the task `{reviewed}`. Don't fix anything yourself. Report \
            every problem that has to be fixed as a finding with the severity `blocking`, and the work \
            goes back with it. The status is about the review: `done` once you looked at everything, \
            also when you reject the work."
        );
        section("Review", rule);
    }
    section("Other agents", describe_neighbors(state, run, task));
    if !spec.checks.is_empty() {
        let names = spec.checks.keys().map(|name| format!("`{name}`")).collect();
        let rule = "Run each of these with the tool `run_check` of the server `ettin`. Each has to pass \
            after your last edit. Earlier passes don't count.";
        section("Checks", format!("{rule}\n\n{}", list(names)));
    }
    if !run.snapshot.is_empty() {
        let names: Vec<&str> = run.snapshot.keys().map(String::as_str).collect();
        section(
            "State before this run",
            format!(
                "The workspace `documents` has the folder `{}`. For {} it holds the changes that were \
                not committed before this run began, the list of changed files and copies of new text \
                files. They are not work of this run.",
                snapshot::FOLDER,
                names.join(", ")
            ),
        );
    }
    for id in &spec.depends_on {
        if let Some(result) = latest_result(state, run, id) {
            let facts = list(result.carry_forward.clone());
            section(
                &format!("Earlier task {id}"),
                format!("{}\n\n{facts}", result.summary).trim().to_owned(),
            );
        }
    }
    for id in &run.after {
        let Some(earlier) = state.runs.get(id) else {
            continue;
        };
        let results = earlier.tasks.iter().filter_map(|task| {
            let result = latest_result(state, earlier, &task.spec.id)?;
            let facts = list(result.carry_forward.clone());
            Some(format!("{}: {}\n{facts}", task.spec.id, result.summary))
        });
        let results: Vec<String> = results.collect();
        section(
            &format!("Earlier run {id}"),
            results.join("\n").trim().to_owned(),
        );
    }
    if let Some(note) = &task.resume_note {
        let rule = "Look at the actual files before you continue, and keep finished work.";
        section(
            &format!("This is attempt {}", task.attempts),
            format!("{note}\n\n{rule}"),
        );
    }
    parts.push(
        "# Rules\n\nNobody can answer questions while you work. Stay within the workspaces above. If you \
        need a decision or a permission, stop and report it. Finished work stays `done` when you had no \
        tool to try it out, just say so in the summary. If files change that you didn't touch, another \
        agent or the user did that, so leave those changes alone. End with the structured result, and only claim \
        what you saw."
            .to_owned(),
    );
    parts.join("\n\n") + "\n"
}
