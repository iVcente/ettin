//! The approval dialog. It shows everything that an approval allows.

use super::{Command, Dashboard, primary, theme, weak};
use crate::ipc::Request;
use crate::model::{Access, Machine, Run, TaskSpec};
use egui::{Id, Label, Modal, RichText, ScrollArea, Ui};

impl Dashboard {
    /// Draws the approval dialog while it is open.
    pub(super) fn show_approval(&mut self, context: &egui::Context) {
        let Some((id, digest)) = self.approving.clone() else {
            return;
        };
        let Some(run) = self.state.runs.get(&id).cloned() else {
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
                            theme::card().show(ui, |ui| show_task(ui, &task.spec));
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
        if let Some(approved) = decided {
            self.approving = None;
            if approved {
                // The digest is the one from when the dialog opened, so it covers what was shown.
                self.command(Command::Send(Request::Approve { run: id, digest }));
            }
        }
    }
}

/// Returns one sentence about the whole run.
fn summary(run: &Run) -> RichText {
    let window = match run.window_hours {
        Some(hours) => format!("New work may start for {hours} hours after the approval."),
        None => "There is no time window.".to_owned(),
    };
    weak(format!(
        "{} ({}), submitted by {}. {window} Each task may use its provider, read or edit the folders \
        below and run the listed checks.",
        run.title, run.id, run.submitted_by
    ))
}

/// Draws what `spec` is allowed to do.
pub(super) fn show_task(ui: &mut Ui, spec: &TaskSpec) {
    ui.set_width(ui.available_width());
    let machine = match spec.machine {
        Machine::Light => "",
        Machine::Heavy => ", heavy work",
        Machine::Quiet => ", needs the machine for itself",
    };
    ui.label(RichText::new(format!("{} with {}{machine}", spec.id, spec.provider)).strong());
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
