//! The approval dialog. It shows everything that an approval allows.

use super::setup::{choose_effort, choose_model};
use super::{Command, Dashboard, primary, theme, weak};
use crate::ipc::Request;
use crate::model::{Access, Machine, ModelChoice, Run, Task, TaskSpec};
use egui::{Id, Label, Modal, RichText, ScrollArea, Ui};
use std::collections::BTreeMap;

/// The state of the approval dialog.
#[derive(Debug, Clone)]
pub(super) struct Approval {
    /// The run.
    run: String,
    /// The digest from when the dialog opened, so an approval covers what was shown.
    digest: String,
    /// The model of every task, as the person sees it. Empty for a run that was approved before.
    choices: BTreeMap<String, ModelChoice>,
}

impl Approval {
    /// Opens the dialog for `run` with the models it would use.
    pub(super) fn new(run: &Run) -> Self {
        let tasks = run.tasks.iter().filter(|_| run.approved_at.is_none());
        Self {
            run: run.id.clone(),
            digest: run.digest.clone(),
            choices: tasks
                .map(|task| (task.spec.id.clone(), task.choice.clone()))
                .collect(),
        }
    }
}

impl Dashboard {
    /// Draws the approval dialog while it is open.
    pub(super) fn show_approval(&mut self, context: &egui::Context) {
        let Some(mut approval) = self.approving.clone() else {
            return;
        };
        let Some(run) = self.state.runs.get(&approval.run).cloned() else {
            self.approving = None;
            return;
        };
        let height = context.content_rect().height();
        let mut decided = None;
        let dialog = Modal::new(Id::unique("approval"))
            .frame(theme::dialog())
            .show(context, |ui| {
                ui.set_width(620.0);
                ui.heading("Approve this run?");
                ui.add(Label::new(summary(&run)).wrap());
                ui.add_space(4.0);
                ScrollArea::vertical()
                    .max_height(height - 220.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for task in &run.tasks {
                            theme::card().show(ui, |ui| {
                                let choice = approval.choices.get_mut(&task.spec.id);
                                show_task(ui, task, choice);
                            });
                        }
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if primary(ui, "Approve and start").clicked() {
                        decided = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        decided = Some(false);
                    }
                });
            });
        if dialog.should_close() {
            decided = decided.or(Some(false));
        }
        self.approving = match decided {
            None => Some(approval),
            Some(false) => None,
            Some(true) => {
                self.command(Command::Send(Request::Approve {
                    run: approval.run,
                    digest: approval.digest,
                    choices: approval.choices,
                }));
                None
            }
        };
    }
}

/// Returns one sentence about the whole run.
fn summary(run: &Run) -> RichText {
    let window = match run.window_hours {
        Some(hours) => format!("New work may start for {hours} hours after the run begins."),
        None => "There is no time window.".to_owned(),
    };
    let after = if run.after.is_empty() {
        String::new()
    } else {
        format!(" It starts after {}.", run.after.join(", "))
    };
    weak(format!(
        "{} ({}), submitted by {}.{after} {window} Each task may use its provider, read or edit the folders \
        below and run the listed checks.",
        run.title, run.id, run.submitted_by
    ))
}

/// Draws what `task` is allowed to do, and lets a person change the `choice` that is still open.
pub(super) fn show_task(ui: &mut Ui, task: &Task, choice: Option<&mut ModelChoice>) {
    let spec = &task.spec;
    ui.set_width(ui.available_width());
    let machine = match spec.machine {
        Machine::Light => "",
        Machine::Heavy => ", heavy work",
        Machine::Quiet => ", needs the machine for itself",
    };
    ui.label(RichText::new(format!("{} with {}{machine}", spec.id, spec.provider)).strong());
    match choice {
        Some(choice) => show_choice(ui, spec, choice),
        None => {
            ui.label(weak("Model").small());
            ui.label(task.choice.to_string());
        }
    }
    let mut line = |label: &str, text: String| {
        ui.add(Label::new(weak(label).small()));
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
                ui.label(weak("Model").small());
                ui.label(model);
            }
            None => choose_model(ui, &spec.provider, &spec.id, &mut choice.model),
        }
        ui.add_space(12.0);
        match &spec.wanted.effort {
            Some(effort) => {
                ui.label(weak("Effort").small());
                ui.label(effort);
            }
            None => choose_effort(ui, &spec.provider, &spec.id, &mut choice.effort),
        }
        if !spec.wanted.is_empty() {
            ui.label(weak("set by the handoff").small());
        }
    });
}
