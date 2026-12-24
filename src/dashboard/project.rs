//! The page of a project: what needs a person, its handoffs as a list, or the timeline.

use super::art::giant_height;
use super::needs::{Need, giant_width};
use super::{Dashboard, Mood, Page, View, art, current_task, duration, moment, name_of, theme};
use crate::engine;
use crate::ipc::Request;
use crate::model::{Run, RunControl, Task, TaskStatus};
use egui::{Frame, Label, Margin, Ui, vec2};
use jiff::Timestamp;
use theme::{Look, Tone};

/// How many finished handoffs the list shows at first.
const RECENT: usize = 20;

impl Dashboard {
    /// Draws the selected project, or how to get one.
    pub(super) fn show_project(&mut self, ui: &mut Ui, now: Timestamp) {
        let Some(project) = self.project.clone() else {
            self.show_empty(ui);
            return;
        };
        let needs = self.needs(&project, now);
        if needs.is_empty() && self.view == Some(View::Needs) {
            self.view = None;
        }
        let fitting = if needs.is_empty() {
            View::List
        } else {
            View::Needs
        };
        match self.view.unwrap_or(fitting) {
            View::Needs => {
                let need = needs.get(self.need.min(needs.len() - 1)).cloned();
                self.loud_page(ui, need.as_ref(), |own, ui| own.show_needs(ui, &needs, now));
            }
            View::List => self.paper_page(ui, Tone::Calm, |own, ui| {
                own.show_header(ui, &project, View::List, &needs);
                own.show_list(ui, &project, now);
            }),
            View::Timeline => self.show_timeline_page(ui, &project, &needs, now),
        }
    }

    /// Draws a yellow page with the giant in its corner.
    pub(super) fn loud_page(
        &mut self,
        ui: &mut Ui,
        need: Option<&Need>,
        contents: impl FnOnce(&mut Self, &mut Ui),
    ) {
        let [claude, codex] = self.moods(need);
        // Without the bars that already took their part at the edges.
        let place = ui.available_rect_before_wrap();
        let used = theme::scroll_page(ui, Tone::Loud, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            contents(self, ui);
            ui.min_rect()
        });
        let width = giant_width(used.width());
        // The giant leaves when the page needs its corner.
        if used.bottom() < place.bottom() - giant_height(width) + 64.0 {
            self.art.giant(ui, claude, codex, place, width);
        }
    }

    /// Draws the page without any project.
    fn show_empty(&mut self, ui: &mut Ui) {
        self.loud_page(ui, None, |own, ui| {
            theme::headline(ui, "Which folder should we work in?");
            theme::note(
                ui,
                "ettin lets Claude and Codex work on your projects while you do something else. Add \
                the folder of a project, or try it out first.",
            );
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if theme::action(ui, "Add a project").clicked() {
                    own.adding = Some(Default::default());
                }
                if theme::outline(ui, "How ettin works").clicked() {
                    own.page = Page::Guide;
                }
            });
        });
    }

    /// Draws the title of `project` with the choice of a view and the button for a new handoff.
    pub(super) fn show_header(&mut self, ui: &mut Ui, project: &str, view: View, needs: &[Need]) {
        ui.horizontal(|ui| {
            theme::from_right(ui, |ui| {
                if theme::action(ui, "Add a handoff").clicked() {
                    self.open_form(project);
                }
                let frame = Frame::new()
                    .fill(theme::DEEP)
                    .corner_radius(12)
                    .inner_margin(Margin::same(4));
                frame.show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (name, other) in [("Timeline", View::Timeline), ("List", View::List)] {
                        let on = Look::filled(theme::PAPER, theme::INK);
                        let off = Look::filled(theme::DEEP, theme::PAPER);
                        let below = Look::filled(theme::VIOLET, theme::PAPER);
                        let looks = if other == view {
                            [on, on]
                        } else {
                            [off, below]
                        };
                        if theme::button(ui, name, 16.0, vec2(84.0, 42.0), looks).clicked() {
                            self.view = Some(other);
                        }
                    }
                });
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(Label::new(theme::strong(project, 46.0)).truncate());
                });
            });
        });
        ui.horizontal(|ui| {
            let stopped = engine::is_stopped(&self.state, project);
            if self.is_online() && !stopped {
                let hint = "Finishes what is running and starts nothing new here.";
                let stop = theme::link(ui, &format!("Stop {project}")).on_hover_text(hint);
                if stop.clicked() {
                    let (project, stopped) = (project.to_owned(), true);
                    self.send(Request::SetStopped { project, stopped });
                }
            }
            if theme::link(ui, "Project settings").clicked() {
                self.page = Page::Options;
            }
        });
        if !needs.is_empty() {
            let text = match needs.len() {
                1 => "Something here needs you".to_owned(),
                count => format!("{count} things here need you"),
            };
            let frame = Frame::new()
                .fill(theme::YELLOW)
                .corner_radius(12)
                .inner_margin(Margin::symmetric(20, 12));
            frame.show(ui, |ui| {
                Tone::Loud.apply(ui);
                ui.horizontal(|ui| {
                    ui.set_min_height(50.0);
                    ui.label(theme::strong(text, 18.0));
                    theme::from_right(ui, |ui| {
                        if theme::action(ui, "Show me").clicked() {
                            self.view = None;
                        }
                    });
                });
            });
        }
        ui.add_space(12.0);
    }

    /// Draws all handoffs of `project` below each other.
    fn show_list(&mut self, ui: &mut Ui, project: &str, now: Timestamp) {
        let runs: Vec<Run> = self.runs_of(project).into_iter().cloned().collect();
        let is_active = |run: &&Run| {
            let mut tasks = run.tasks.iter();
            tasks.any(|task| task.status == TaskStatus::Active)
        };
        let working: Vec<&Run> = runs.iter().filter(is_active).collect();
        let next = runs.iter().filter(|run| !is_active(run) && !run.is_over());
        let next: Vec<&Run> = next.collect();
        let mut finished: Vec<&Run> = runs
            .iter()
            .filter(|run| run.is_over() && !is_active(run))
            .collect();
        finished.sort_by_key(|run| std::cmp::Reverse(self.finished_at(run)));
        if runs.is_empty() {
            theme::title(ui, "Nothing to do yet.", 30.0);
            theme::note(
                ui,
                "Add a handoff here, or ask Claude or Codex in one of your own sessions to write \
                handoffs for ettin.",
            );
            return;
        }
        if !working.is_empty() {
            let columns = if ui.available_width() > 700.0 {
                working.len().clamp(1, 2)
            } else {
                1
            };
            for row in working.chunks(columns) {
                ui.columns(columns, |columns| {
                    for (ui, run) in columns.iter_mut().zip(row) {
                        self.show_working(ui, run, now);
                    }
                });
            }
            ui.add_space(20.0);
        }
        if !next.is_empty() {
            ui.label(theme::strong("Next", 22.0));
            for run in next {
                self.show_next(ui, run, now);
            }
            ui.add_space(20.0);
        }
        if !finished.is_empty() {
            ui.label(theme::strong("Finished", 22.0));
            let count = finished.len();
            for run in finished.into_iter().take(RECENT) {
                self.show_finished(ui, run, now);
            }
            if count > RECENT {
                theme::note(ui, format!("{} older ones are not shown.", count - RECENT));
            }
        }
    }

    /// Returns when the last attempt of `run` ended, or when it was added.
    pub(super) fn finished_at(&self, run: &Run) -> Timestamp {
        let own = self.state.attempts.values().filter(|own| own.run == run.id);
        let ends = own.filter_map(|attempt| match attempt.phase {
            crate::model::Phase::Finished { at, .. } => Some(at),
            _ => None,
        });
        ends.max().unwrap_or(run.submitted_at)
    }

    /// Draws the big card of a run that an agent works on.
    fn show_working(&mut self, ui: &mut Ui, run: &Run, now: Timestamp) {
        let Some(task) = current_task(run) else {
            return;
        };
        let provider = &task.spec.provider;
        let frame = Frame::new()
            .fill(color_of(provider))
            .corner_radius(16)
            .inner_margin(Margin::symmetric(22, 20));
        let shown = frame.show(ui, |ui| {
            ui.visuals_mut().override_text_color = Some(theme::INK);
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                self.art.head(ui, provider, Mood::Busy, 84.0);
                ui.vertical(|ui| {
                    ui.add_space(10.0);
                    let attempts = self.attempts(&run.id, &task.spec.id);
                    let time = attempts.last().map(|attempt| duration(attempt, now));
                    let step = step_of(run, task);
                    let time = time.unwrap_or_default();
                    ui.label(theme::strong(
                        format!("{}, {time} in{step}", name_of(provider)),
                        15.5,
                    ));
                    theme::title(ui, &run.title, 26.0);
                });
            });
        });
        if theme::clickable(ui, &shown.response, &run.title, false, (16, theme::INK)) {
            self.open_handoff(&run.id);
        }
    }

    /// Draws a run that waits.
    fn show_next(&mut self, ui: &mut Ui, run: &Run, now: Timestamp) {
        let Some(task) = current_task(run) else {
            return;
        };
        let stuck = matches!(task.status, TaskStatus::Partial | TaskStatus::Blocked);
        let text = if stuck {
            "Needs you".to_owned()
        } else {
            self.why(run, task, now) + &step_of(run, task)
        };
        let paused = run.control == RunControl::Paused;
        let word = if paused {
            "Continue"
        } else if run.has_started() {
            "See more"
        } else {
            "Change"
        };
        let mood = if stuck { Mood::Asking } else { Mood::Asleep };
        if self.show_row(ui, &task.spec.provider, mood, run, &text, word) {
            match word {
                "Continue" => self.send(Request::Resume {
                    run: run.id.clone(),
                }),
                "Change" => self.edit(run),
                _ => self.open_handoff(&run.id),
            }
        }
    }

    /// Draws a run that is over.
    fn show_finished(&mut self, ui: &mut Ui, run: &Run, now: Timestamp) {
        let Some(task) = run.tasks.last() else {
            return;
        };
        let end = moment(self.finished_at(run), now);
        let text = if run.control == RunControl::Cancelled && !run.is_done() {
            format!("Cancelled. {end}")
        } else {
            format!("{end}. {}", task.outcome)
        };
        if self.show_row(ui, &task.spec.provider, Mood::Awake, run, &text, "See more") {
            self.open_handoff(&run.id);
        }
    }

    /// Draws one line about `run`. Returns true if its action was clicked.
    fn show_row(
        &mut self,
        ui: &mut Ui,
        provider: &str,
        mood: Mood,
        run: &Run,
        text: &str,
        action: &str,
    ) -> bool {
        theme::rule(ui);
        ui.horizontal(|ui| {
            ui.set_min_height(52.0);
            self.art.head(ui, provider, mood, 40.0);
            theme::from_right(ui, |ui| {
                let clicked = theme::link(ui, action).clicked();
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let room = ui.available_width();
                    ui.scope(|ui| {
                        ui.set_width(room * 0.46);
                        let title = Label::new(theme::strong(&run.title, 19.0)).truncate();
                        let title = ui.add(title.sense(egui::Sense::click()));
                        let title = title.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if title.hovered() {
                            let edge = egui::Stroke::new(1.0, Tone::of(ui).text());
                            let line = title.rect.bottom() - 2.0;
                            ui.painter().hline(title.rect.x_range(), line, edge);
                        }
                        if title.on_hover_text(&run.title).clicked() {
                            self.open_handoff(&run.id);
                        }
                    });
                    ui.add(Label::new(text).truncate()).on_hover_text(text);
                });
                clicked
            })
        })
        .inner
    }
}

/// Returns the color of everything that belongs to `provider`.
pub(super) fn color_of(provider: &str) -> egui::Color32 {
    if art::is_claude(provider) {
        theme::ORANGE
    } else {
        theme::SKY
    }
}

/// Returns which step of `run` the `task` is, or nothing if there is only one.
pub(super) fn step_of(run: &Run, task: &Task) -> String {
    let position = run.tasks.iter().position(|own| own.spec.id == task.spec.id);
    match (run.tasks.len(), position) {
        (0 | 1, _) | (_, None) => String::new(),
        (count, Some(index)) => format!(", step {} of {count}", index + 1),
    }
}
