//! The panel about one task, and the simple Markdown of the report.

use super::{Command, Dashboard, dot, duration, plan, theme, weak};
use crate::clock::local;
use crate::ipc::Request;
use crate::model::{Attempt, Phase, Run, RunControl, Severity, Task, TaskStatus, WorkerResult};
use egui::{Grid, Label, RichText, ScrollArea, TextEdit, Ui};
use jiff::Timestamp;

impl Dashboard {
    /// Draws the details of `task`.
    pub(super) fn show_detail(&mut self, ui: &mut Ui, run: &Run, task: &Task, now: Timestamp) {
        ui.horizontal(|ui| {
            ui.heading(&task.spec.id);
            dot(ui, theme::status_color(task.status));
            ui.label(task.status.to_string());
        });
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.add(Label::new(self.news(run, task, now)).wrap());
            if matches!(task.status, TaskStatus::Partial | TaskStatus::Blocked) {
                self.show_retry(ui, run, task);
            }
            let attempts: Vec<Attempt> = self
                .attempts(&run.id, &task.spec.id)
                .into_iter()
                .cloned()
                .collect();
            if let Some(latest) = attempts.last() {
                let number = self.attempt.unwrap_or(latest.number);
                title(ui, "Attempts");
                ui.horizontal_wrapped(|ui| {
                    for attempt in &attempts {
                        let text = format!("Attempt {}", attempt.number);
                        if ui
                            .selectable_label(attempt.number == number, text)
                            .clicked()
                        {
                            // The latest one stays selected when a newer one appears.
                            self.attempt =
                                (attempt.number != latest.number).then_some(attempt.number);
                        }
                    }
                });
                if let Some(attempt) = attempts.iter().find(|attempt| attempt.number == number) {
                    self.show_attempt(ui, attempt, now);
                }
            }
            title(ui, "Plan");
            theme::card().show(ui, |ui| plan::show_task(ui, task, None));
        });
    }

    /// Draws what a person can do about a task that ended without success.
    fn show_retry(&mut self, ui: &mut Ui, run: &Run, task: &Task) {
        if run.control == RunControl::Cancelled {
            return;
        }
        let online = self.connection == super::Connection::Running;
        let label = ui.label(weak("Your answer or instructions for the next try").small());
        let field = TextEdit::multiline(&mut self.answer).desired_rows(2);
        ui.add(field.desired_width(f32::INFINITY))
            .labelled_by(label.id);
        ui.horizontal(|ui| {
            let (id, name) = (run.id.clone(), task.spec.id.clone());
            let retry = ui.add_enabled(online, egui::Button::new("Retry this task"));
            if retry.clicked() {
                let answer = std::mem::take(&mut self.answer);
                self.command(Command::Send(Request::Retry {
                    run: id,
                    task: name,
                    answer: Some(answer).filter(|answer| !answer.trim().is_empty()),
                }));
                return;
            }
            let hint = "Counts the task as done, so that everything after it can go on.";
            let accept = ui.add_enabled(online, egui::Button::new("Accept as it is"));
            if accept.on_hover_text(hint).clicked() {
                self.command(Command::Send(Request::Accept {
                    run: id,
                    task: name,
                }));
            }
        });
    }

    /// Draws one attempt with its evidence and output.
    fn show_attempt(&self, ui: &mut Ui, attempt: &Attempt, now: Timestamp) {
        let time = duration(attempt, now);
        let about = match &attempt.phase {
            Phase::Reserved => "Starting.".to_owned(),
            Phase::Running { host, .. } => format!("Running for {time}, process {}.", host.pid),
            Phase::Finished { .. } => format!("Took {time}."),
        };
        ui.label(weak(format!(
            "Started {}. {about}",
            local(attempt.reserved_at)
        )));
        if let Phase::Finished {
            verdict,
            result,
            gaps,
            ..
        } = &attempt.phase
        {
            ui.add(Label::new(verdict).wrap());
            for gap in gaps {
                bullet(ui, gap, theme::WARNING);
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
                    (theme::SUCCESS, "passed")
                } else {
                    (theme::ERROR, "failed")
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
            theme::field().show(ui, |ui| {
                ui.set_width(ui.available_width());
                let area = ScrollArea::vertical()
                    .id_salt("output")
                    .max_height(220.0)
                    .stick_to_bottom(true);
                area.show(ui, |ui| {
                    let text = RichText::new(self.files.output.trim_end()).monospace();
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
                (theme::SUCCESS, "met")
            } else {
                (theme::ERROR, "not met")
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
                Severity::Blocking => (theme::ERROR, "Blocking"),
                Severity::Minor => (theme::WARNING, "Minor"),
            };
            bullet(ui, &format!("{word}: {}", finding.description), color);
        }
    }
    if !result.decisions_needed.is_empty() {
        title(ui, "Decisions needed");
        for decision in &result.decisions_needed {
            bullet(ui, decision, theme::WARNING);
        }
    }
}

/// Draws the title of a section.
fn title(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).strong());
}

/// Draws one line of a list with a colored dot.
fn bullet(ui: &mut Ui, text: &str, color: egui::Color32) {
    ui.horizontal_top(|ui| {
        dot(ui, color);
        ui.add(Label::new(text).wrap());
    });
}

/// Draws the Markdown that [`crate::report::render`] produces: titles, tables, lists and paragraphs.
pub(super) fn markdown(ui: &mut Ui, text: &str) {
    let mut table: Vec<&str> = Vec::new();
    // The empty line at the end closes a table on the last line.
    for (index, line) in text.lines().chain([""]).enumerate() {
        if line.starts_with('|') {
            table.push(line);
            continue;
        }
        if !table.is_empty() {
            show_table(ui, index, &table);
            table.clear();
        }
        let plain = line.replace("**", "").replace('`', "");
        if let Some(rest) = plain.strip_prefix("# ") {
            ui.heading(rest);
        } else if let Some(rest) = plain.strip_prefix("## ") {
            title(ui, rest);
        } else if let Some(rest) = plain.strip_prefix("- ") {
            bullet(ui, rest, theme::WEAK);
        } else if !plain.is_empty() {
            ui.add(Label::new(plain).wrap());
        }
    }
}

/// Draws the lines of a Markdown table. The number `id` tells tables apart.
fn show_table(ui: &mut Ui, id: usize, lines: &[&str]) {
    let columns = lines
        .first()
        .map_or(1, |line| line.matches('|').count() - 1);
    // The last column takes what the short ones before it leave over.
    let last_width = (ui.available_width() - 85.0 * (columns.saturating_sub(1)) as f32).max(160.0);
    Grid::new(("table", id))
        .spacing([16.0, 6.0])
        .min_col_width(0.0)
        .max_col_width(last_width)
        .show(ui, |ui| {
            let rows = lines.iter().filter(|line| !line.starts_with("|---"));
            for (row, line) in rows.enumerate() {
                let cells = line.trim_matches('|').split('|').map(str::trim);
                for cell in cells {
                    let text = if row == 0 {
                        weak(cell)
                    } else {
                        RichText::new(cell)
                    };
                    ui.add(Label::new(text).wrap());
                }
                ui.end_row();
            }
        });
}
