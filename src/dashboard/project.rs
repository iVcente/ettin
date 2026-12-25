//! The page of a project: what needs a person, or the timeline.

use super::art::giant_height;
use super::needs::{Need, giant_width};
use super::{Dashboard, Page, View, art, theme};
use crate::model::{Run, Task};
use egui::{Frame, Label, Margin, Ui};
use jiff::Timestamp;
use theme::Tone;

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
            View::Timeline
        } else {
            View::Needs
        };
        match self.view.unwrap_or(fitting) {
            View::Needs => {
                let need = needs.get(self.need.min(needs.len() - 1)).cloned();
                self.loud_page(ui, need.as_ref(), |own, ui| own.show_needs(ui, &needs, now));
            }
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

    /// Draws the title of `project` with the button for a new handoff.
    pub(super) fn show_header(&mut self, ui: &mut Ui, project: &str, needs: &[Need]) {
        ui.horizontal(|ui| {
            theme::from_right(ui, |ui| {
                if theme::action(ui, "Add a handoff").clicked() {
                    self.open_form(project);
                }
                // In this row it doesn't move the timeline when a person starts or stops the project.
                ui.add_space(12.0);
                self.note_stopped(ui, project);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(Label::new(theme::strong(project, 46.0)).truncate());
                });
            });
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
}

/// Returns the shades of everything that belongs to `provider`.
pub(super) fn color_of(provider: &str) -> theme::Shades {
    if art::is_claude(provider) {
        theme::ORANGE
    } else {
        theme::BLUE
    }
}

/// Returns the tone of cards about the work of `provider`.
pub(super) fn tone_of(provider: &str) -> Tone {
    if art::is_claude(provider) {
        Tone::Claude
    } else {
        Tone::Codex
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
