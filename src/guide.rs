//! The manual for agents that prepare work, together with what this installation offers.

use crate::config::{Home, Project};
use crate::model::State;
use std::fmt::Write;

/// The part that is the same everywhere.
const MANUAL: &str = include_str!("guide.md");

/// Returns the manual for `home`, whose saved `state` is known if there is any yet.
///
/// The `program` is the ettin executable, which is rarely in the search path.
pub fn render(home: &Home, state: &State, program: &str) -> String {
    let mut text = MANUAL.to_owned();
    let mut line = |content: String| {
        // Writing to a String can't fail.
        let _ = writeln!(text, "{content}");
    };
    line("\n## This computer\n".to_owned());
    line(format!(
        "- `ettin` stands for `& '{program}'` in PowerShell. It is not in the search path."
    ));
    match home.settings() {
        Ok(settings) if settings.providers.is_empty() => {
            line("- There are no providers yet. Ask the user to open ettin and set it up.".into());
        }
        Ok(settings) => {
            for name in settings.providers.keys() {
                line(format!(
                    "- Provider `{name}`. A task that names no model or no effort gets the default that \
                    is set in this program itself."
                ));
            }
        }
        Err(error) => line(format!("- The settings can't be used: {error}")),
    }
    let projects = home.projects();
    if projects.is_empty() {
        line("- There are no projects yet.".to_owned());
    }
    for id in projects {
        line(format!("\n### Project `{id}`\n"));
        let known = state.projects.get(&id);
        line(if known.is_some_and(|project| project.automatic) {
            "- New runs start by themselves, without approval.".to_owned()
        } else {
            "- New runs wait until the user approves them.".to_owned()
        });
        if known.is_some_and(|project| project.stopped) {
            line("- The user stopped it, so its runs wait until the user starts it again.".into());
        }
        match home.project(&id) {
            Ok(project) => describe(&project, &mut line),
            Err(error) => line(format!("- It can't be used: {error}")),
        }
    }
    text
}

/// Lists what handoffs can name in `project`.
fn describe(project: &Project, line: &mut impl FnMut(String)) {
    for (name, folder) in &project.workspaces {
        line(format!("- Workspace `{name}`: {}", folder.display()));
    }
    for (name, path) in &project.documents {
        let kind = if path.is_dir() {
            format!("the folder {}, name files as `{name}/...`", path.display())
        } else {
            path.display().to_string()
        };
        line(format!("- Document `{name}`: {kind}"));
    }
    for (name, check) in &project.checks {
        line(format!(
            "- Check `{name}`, needs the workspace `{}`: {} {}",
            check.workspace,
            check.program.display(),
            check.args.join(" ")
        ));
    }
    if project.checks.is_empty() {
        line("- It has no checks, so nothing proves the work but a review.".to_owned());
    }
}
