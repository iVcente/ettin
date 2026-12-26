//! The plan of a task: everything that an approval allows.

use super::setup::{choose_effort, choose_model, own_default};
use super::{markdown, name_of, sentence, theme};
use crate::adapter::Model;
use crate::model::{Access, Machine, ModelChoice, Task, TaskSpec};
use egui::{Frame, Label, Margin, Ui};

/// The room for the name of a fact on the left.
const NAMES: f32 = 120.0;

/// Draws what `task` is allowed to do and its instructions, and lets a person change the `choice` that is
/// still open to one of the models.
pub(super) fn show_task(ui: &mut Ui, task: &Task, choice: Option<(&mut ModelChoice, &[Model])>) {
    show_basics(ui, task, choice);
    show_rules(ui, task);
    fact(ui, "Instructions", |_| {});
    show_brief(ui, task);
}

/// Draws what every task has: its model and its folders. It lets a person change the model like show_task().
pub(super) fn show_basics(ui: &mut Ui, task: &Task, choice: Option<(&mut ModelChoice, &[Model])>) {
    let spec = &task.spec;
    ui.set_width(ui.available_width());
    let machine = match spec.machine {
        Machine::Light => "",
        Machine::Heavy => ", heavy work",
        Machine::Quiet => ", needs the machine for itself",
    };
    let name = name_of(&spec.provider);
    match choice {
        Some((choice, models)) => {
            ui.label(theme::strong(
                format!("{} with {name}{machine}", spec.id),
                18.0,
            ));
            show_choice(ui, spec, choice, models);
        }
        None => fact(ui, "Model", |ui| {
            ui.add(Label::new(format!("{}{machine}", task.choice)).wrap());
        }),
    }
    for workspace in &spec.workspaces {
        let access = match workspace.access {
            Access::Read => "May read",
            Access::Write => "May edit",
        };
        line(ui, access, workspace.path.display().to_string());
    }
}

/// Draws what only some tasks have: what they come after, their checks and when they are done.
pub(super) fn show_rules(ui: &mut Ui, task: &Task) {
    let spec = &task.spec;
    if !spec.depends_on.is_empty() {
        line(ui, "Starts after", spec.depends_on.join(", "));
    }
    for (name, check) in &spec.checks {
        let command = format!("{} {}", check.program.display(), check.args.join(" "));
        line(ui, &format!("Check {name}"), command);
    }
    if !spec.criteria.is_empty() {
        let criteria = spec.criteria.iter().map(|id| sentence(id));
        line(ui, "Done when", criteria.collect::<Vec<_>>().join("\n"));
    }
}

/// Draws the instructions of `task`.
pub(super) fn show_brief(ui: &mut Ui, task: &Task) {
    let frame = Frame::new()
        .fill(theme::Tone::of(ui).sunken())
        .corner_radius(10)
        .inner_margin(Margin::symmetric(18, 14));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        markdown::show(ui, task.spec.brief.trim());
    });
}

/// Draws a fact that is only a `text`.
fn line(ui: &mut Ui, name: &str, text: String) {
    fact(ui, name, |ui| {
        ui.add(Label::new(text).wrap().selectable(true));
    });
}

/// Draws a fact with its `name` on the left.
pub(super) fn fact(ui: &mut Ui, name: &str, contents: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.scope(|ui| {
            ui.set_width(NAMES);
            theme::note(ui, name);
        });
        ui.vertical(contents);
    });
}

/// Draws the model and the effort of `spec`. What the handoff says is shown, but can't be changed.
fn show_choice(ui: &mut Ui, spec: &TaskSpec, choice: &mut ModelChoice, models: &[Model]) {
    let own = own_default(&spec.provider);
    // What is written in the handoff decides which efforts there are.
    if spec.wanted.model.is_some() {
        choice.model.clone_from(&spec.wanted.model);
    }
    ui.horizontal(|ui| {
        match &spec.wanted.model {
            Some(model) => {
                ui.label("Model");
                ui.label(model);
            }
            None => choose_model(ui, &spec.id, Some(&own), models, choice),
        }
        ui.add_space(12.0);
        match &spec.wanted.effort {
            Some(effort) => {
                ui.label("Effort");
                ui.label(effort);
            }
            None => choose_effort(ui, &spec.id, Some(&own), models, choice),
        }
        if !spec.wanted.is_empty() {
            theme::note(ui, "set by the handoff");
        }
    });
}
