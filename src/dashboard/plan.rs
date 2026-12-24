//! The plan of a task: everything that an approval allows.

use super::setup::{choose_effort, choose_model};
use super::{name_of, theme};
use crate::model::{Access, Machine, ModelChoice, Task, TaskSpec};
use egui::{Label, Ui};

/// Draws what `task` is allowed to do, and lets a person change the `choice` that is still open.
pub(super) fn show_task(ui: &mut Ui, task: &Task, choice: Option<&mut ModelChoice>) {
    let spec = &task.spec;
    ui.set_width(ui.available_width());
    let machine = match spec.machine {
        Machine::Light => "",
        Machine::Heavy => ", heavy work",
        Machine::Quiet => ", needs the machine for itself",
    };
    let name = name_of(&spec.provider);
    ui.label(theme::strong(
        format!("{} with {name}{machine}", spec.id),
        18.0,
    ));
    match choice {
        Some(choice) => show_choice(ui, spec, choice),
        None => {
            theme::note(ui, "Model");
            ui.label(task.choice.to_string());
        }
    }
    let mut line = |label: &str, text: String| {
        theme::note(ui, label);
        ui.add(Label::new(text).wrap());
    };
    if !spec.depends_on.is_empty() {
        line("Starts after", spec.depends_on.join(", "));
    }
    if let Some(target) = &spec.reviews {
        line("Reviews", format!("{target}, and can reopen it once"));
    }
    for workspace in &spec.workspaces {
        let access = match workspace.access {
            Access::Read => "May read",
            Access::Write => "May edit",
        };
        line(access, workspace.path.display().to_string());
    }
    for (name, check) in &spec.checks {
        let command = format!("{} {}", check.program.display(), check.args.join(" "));
        line(&format!("Check '{name}' runs"), command);
    }
    if !spec.criteria.is_empty() {
        line("Done when", spec.criteria.join(", "));
    }
    line("Instructions", spec.brief.trim().to_owned());
}

/// Draws the model and the effort of `spec`. What the handoff says is shown, but can't be changed.
fn show_choice(ui: &mut Ui, spec: &TaskSpec, choice: &mut ModelChoice) {
    ui.horizontal(|ui| {
        match &spec.wanted.model {
            Some(model) => {
                ui.label("Model");
                ui.label(model);
            }
            None => choose_model(ui, &spec.provider, &spec.id, &mut choice.model),
        }
        ui.add_space(12.0);
        match &spec.wanted.effort {
            Some(effort) => {
                ui.label("Effort");
                ui.label(effort);
            }
            None => choose_effort(ui, &spec.provider, &spec.id, &mut choice.effort),
        }
        if !spec.wanted.is_empty() {
            theme::note(ui, "set by the handoff");
        }
    });
}
