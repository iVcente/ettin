//! The page about one run: its steps, every attempt and what proves the work.

use super::{Dashboard, Mood, duration, moment, name_of, plan, theme};
use crate::clock::local;
use crate::ipc::Request;
use crate::model::{Attempt, Phase, Run, RunControl, Severity, Task, TaskStatus, WorkerResult};
use crate::report;
use egui::{Label, RichText, ScrollArea, Sense, Ui};
use jiff::Timestamp;

impl Dashboard {
    /// Draws the page of `run`.
    pub(super) fn show_handoff(&mut self, ui: &mut Ui, run: &Run, now: Timestamp) {
        if theme::link(ui, &format!("Back to {}", run.project)).clicked() {
            self.go_back();
        }
        theme::title(ui, &run.title, 42.0);
        let how = match (run.approved_at, run.automatic) {
            (None, _) => "It waits for your OK.".to_owned(),
            (Some(at), true) => format!("Started without asking: {}.", moment(at, now)),
            (Some(at), false) => format!("You said yes: {}.", moment(at, now)),
        };
        theme::note(ui, format!("Added by {}. {how}", run.submitted_by));
        ui.horizontal_wrapped(|ui| self.show_actions(ui, run, now));
        ui.add_space(12.0);
        for task in &run.tasks {
            theme::on_card(ui, |ui| self.show_step(ui, run, task, now));
            ui.add_space(6.0);
        }
    }

    /// Draws what a person can do with `run` as a whole.
    fn show_actions(&mut self, ui: &mut Ui, run: &Run, now: Timestamp) {
        if self.is_online() && !run.is_over() {
            let id = run.id.clone();
            match run.control {
                RunControl::Active => {
                    let hint = "Current work finishes, nothing new of this handoff starts.";
                    let hold = theme::link(ui, "Put on hold").on_hover_text(hint);
                    if hold.clicked() {
                        self.send(Request::Pause { run: id });
                    }
                }
                RunControl::Paused | RunControl::Cancelled => {
                    if theme::link(ui, "Continue").clicked() {
                        self.send(Request::Resume { run: id });
                    }
                }
            }
            if !run.has_started() && theme::link(ui, "Change").clicked() {
                self.edit(run);
            }
            if theme::link(ui, "Cancel this handoff").clicked() {
                self.cancelling = Some(run.id.clone());
            }
        }
        if theme::link(ui, "Copy the report").clicked() {
            ui.ctx().copy_text(report::render(&self.state, run, now));
        }
    }

    /// Draws one `task` of `run`, with everything about it if it is selected.
    fn show_step(&mut self, ui: &mut Ui, run: &Run, task: &Task, now: Timestamp) {
        let id = &task.spec.id;
        let agent = name_of(&task.spec.provider);
        let (mood, state) = match task.status {
            TaskStatus::Pending => (Mood::Asleep, self.why(run, task, now)),
            TaskStatus::Active => (Mood::Busy, "Working".to_owned()),
            TaskStatus::Done => (Mood::Awake, "Done".to_owned()),
            TaskStatus::Partial => (Mood::Asking, "Not finished".to_owned()),
            TaskStatus::Blocked => (Mood::Asking, "Stopped".to_owned()),
        };
        let open = self.task.as_ref() == Some(id);
        ui.horizontal(|ui| {
            self.art.head(ui, &task.spec.provider, mood, 48.0);
            ui.vertical(|ui| {
                let name = if run.tasks.len() > 1 {
                    format!("{agent}: {id}")
                } else {
                    agent.clone()
                };
                ui.label(theme::strong(name, 20.0));
                theme::note(ui, state);
            });
        });
        if task.status != TaskStatus::Pending || task.attempts > 0 {
            ui.add(Label::new(&task.outcome).wrap());
        }
        if run.tasks.len() > 1 {
            let text = if open {
                "Hide the details"
            } else {
                "Show the details"
            };
            if theme::link(ui, text).clicked() {
                self.task = (!open).then(|| id.clone());
                self.attempt = None;
            }
        }
        if !open {
            return;
        }
        let attempts = self.attempts(&run.id, id).into_iter().cloned();
        let attempts: Vec<Attempt> = attempts.collect();
        if let Some(latest) = attempts.last() {
            let number = self.attempt.unwrap_or(latest.number);
            if attempts.len() > 1 {
                ui.horizontal_wrapped(|ui| {
                    for attempt in &attempts {
                        let text = format!("Attempt {}", attempt.number);
                        let chosen = attempt.number == number;
                        if ui.selectable_label(chosen, text).clicked() {
                            // The latest one stays selected when a newer one appears.
                            self.attempt =
                                (attempt.number != latest.number).then_some(attempt.number);
                        }
                    }
                });
            }
            if let Some(attempt) = attempts.iter().find(|attempt| attempt.number == number) {
                self.show_attempt(ui, attempt, now);
            }
        }
        title(ui, "The plan");
        plan::show_task(ui, task, None);
    }

    /// Draws one attempt with its evidence and output.
    fn show_attempt(&self, ui: &mut Ui, attempt: &Attempt, now: Timestamp) {
        let time = duration(attempt, now);
        let about = match &attempt.phase {
            Phase::Reserved => "Starting.".to_owned(),
            Phase::Running { host, .. } => format!("Running for {time}, process {}.", host.pid),
            Phase::Finished { .. } => format!("Took {time}."),
        };
        theme::note(
            ui,
            format!("Started {}. {about}", local(attempt.reserved_at)),
        );
        if let Phase::Finished {
            verdict,
            result,
            gaps,
            ..
        } = &attempt.phase
        {
            ui.add(Label::new(verdict).wrap());
            for gap in gaps {
                bullet(ui, gap, theme::YELLOW);
            }
            if let Some(result) = result {
                show_result(ui, result);
            }
        }
        // The files arrive a moment after the selection.
        if self.files.attempt != attempt.id() {
            return;
        }
        if !self.files.checks.is_empty() {
            title(ui, "Checks");
            for check in &self.files.checks {
                let (color, word) = if check.success {
                    (theme::VIOLET, "passed")
                } else {
                    (theme::RED, "failed")
                };
                bullet(
                    ui,
                    &format!("{} {word} at {}", check.check, local(check.ended_at)),
                    color,
                );
            }
        }
        if !self.files.output.is_empty() {
            title(ui, "End of the output");
            let field = egui::Frame::new().fill(theme::INK).corner_radius(8);
            field.inner_margin(12).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let area = ScrollArea::vertical()
                    .id_salt("output")
                    .max_height(220.0)
                    .stick_to_bottom(true);
                area.show(ui, |ui| {
                    let text = RichText::new(self.files.output.trim_end())
                        .monospace()
                        .color(theme::PAPER);
                    ui.add(Label::new(text).wrap().selectable(true));
                });
            });
        }
    }
}

/// Draws what the agent reported.
fn show_result(ui: &mut Ui, result: &WorkerResult) {
    if !result.acceptance.is_empty() {
        title(ui, "Criteria");
        for entry in &result.acceptance {
            let (color, word) = if entry.met {
                (theme::VIOLET, "met")
            } else {
                (theme::RED, "not met")
            };
            bullet(
                ui,
                &format!("{} {word}: {}", entry.id, entry.evidence),
                color,
            );
        }
    }
    if !result.findings.is_empty() {
        title(ui, "Findings");
        for finding in &result.findings {
            let (color, word) = match finding.severity {
                Severity::Blocking => (theme::RED, "Blocking"),
                Severity::Minor => (theme::YELLOW, "Minor"),
            };
            bullet(ui, &format!("{word}: {}", finding.description), color);
        }
    }
    if !result.decisions_needed.is_empty() {
        title(ui, "Decisions needed");
        for decision in &result.decisions_needed {
            bullet(ui, decision, theme::YELLOW);
        }
    }
}

/// Draws the title of a section.
fn title(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(theme::strong(text, 17.0));
}

/// Draws one line of a list with a colored dot.
fn bullet(ui: &mut Ui, text: &str, color: egui::Color32) {
    ui.horizontal_top(|ui| {
        dot(ui, color);
        ui.add(Label::new(text).wrap());
    });
}

/// Draws the colored dot in front of a line.
fn dot(ui: &mut Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 22.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 5.0, color);
}
