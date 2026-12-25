//! The settings of one project: how its handoffs start, its group, and how to remove it.

use super::{Dashboard, Page, theme};
use crate::engine;
use crate::ipc::Request;
use egui::{Id, Modal, TextEdit, Ui};
use theme::Tone;

/// The most letters in the name of a group, so that it fits into the side bar.
const GROUP_LENGTH: usize = 24;

impl Dashboard {
    /// Draws the page with everything that a person can decide about `project`.
    pub(super) fn show_options(&mut self, ui: &mut Ui, project: &str) {
        let (title, hint) = (
            format!("Settings of {project}"),
            format!("Back to {project}"),
        );
        if theme::title_with_back(ui, title, 46.0, &hint) {
            self.go_back();
        }
        ui.add_space(12.0);
        ui.set_max_width(760.0);
        let online = self.is_online();
        ui.add_enabled_ui(online, |ui| {
            let known = self.state.projects.get(project);
            let automatic = known.is_some_and(|project| project.automatic);
            let hint = "Whatever an agent adds here starts right away, within the folders of this \
                project. Handoffs that already wait still need your OK.";
            let title = "Start new handoffs without asking";
            if let Some(automatic) = theme::switch(ui, title, hint, automatic) {
                let project = project.to_owned();
                self.send(Request::SetAutomatic { project, automatic });
            }
            ui.add_space(16.0);
            theme::title(ui, "Group", 24.0);
            theme::note(ui, "Projects of one group stand together in the side bar.");
            self.show_groups(ui, project);
            ui.add_space(16.0);
            theme::title(ui, "Remove this project", 24.0);
            theme::note(
                ui,
                "ettin forgets the project, its handoffs and their history, and stops its agents. The \
                folder with your files is not deleted.",
            );
            ui.add_space(4.0);
            if theme::outline(ui, &format!("Remove {project}")).clicked() {
                self.removing = Some(project.to_owned());
            }
        });
    }

    /// Returns the names of all groups.
    fn groups(&self) -> Vec<String> {
        let projects = self.projects();
        let groups = projects.iter().filter_map(|project| self.group_of(project));
        let mut groups: Vec<String> = groups.collect();
        groups.sort();
        groups.dedup();
        groups
    }

    /// Returns the group of `project`.
    pub(super) fn group_of(&self, project: &str) -> Option<String> {
        self.state.projects.get(project)?.group.clone()
    }

    /// Draws the choice of a group for `project`.
    fn show_groups(&mut self, ui: &mut Ui, project: &str) {
        let own = self.group_of(project);
        let mut wanted = None;
        ui.horizontal_wrapped(|ui| {
            if theme::choice(ui, "No group", own.is_none()) {
                wanted = Some(None);
            }
            for group in self.groups() {
                if theme::choice(ui, &group, own.as_ref() == Some(&group)) {
                    wanted = Some(Some(group));
                }
            }
        });
        ui.horizontal(|ui| {
            ui.set_min_height(50.0);
            let label = ui.label("New group");
            let field = theme::field(TextEdit::singleline(&mut self.new_group));
            let field = field.char_limit(GROUP_LENGTH).desired_width(240.0);
            let field = ui.add(field).labelled_by(label.id);
            let name = self.new_group.trim().to_owned();
            let entered =
                field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            ui.add_enabled_ui(!name.is_empty(), |ui| {
                let clicked = theme::outline(ui, "Create").clicked();
                if (clicked || entered) && !name.is_empty() {
                    wanted = Some(Some(name));
                }
            });
        });
        if let Some(group) = wanted.filter(|group| *group != own) {
            self.new_group.clear();
            let project = project.to_owned();
            self.send(Request::SetGroup { project, group });
        }
    }

    /// Asks once more before a project is removed, while that is open.
    pub(super) fn show_removing(&mut self, context: &egui::Context) {
        let Some(project) = self.removing.clone() else {
            return;
        };
        let count = self.runs_of(&project).len();
        let handoffs = match count {
            0 => "It has no handoffs.".to_owned(),
            1 => "Its handoff goes with it.".to_owned(),
            count => format!("Its {count} handoffs go with it, also those that still wait."),
        };
        let busy = engine::is_busy(&self.state, &project);
        let agents = if busy {
            " An agent is working in it right now and stops at once. What it already changed stays."
        } else {
            ""
        };
        let mut decided = None;
        let dialog = Modal::new(Id::unique("removing")).frame(theme::dialog());
        let dialog = dialog.show(context, |ui| {
            Tone::Paper.apply(ui);
            ui.set_width(460.0);
            theme::title(ui, format!("Remove {project} from ettin?"), 28.0);
            theme::note(
                ui,
                format!("{handoffs}{agents} The folder with your files is not deleted."),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if theme::action(ui, "Remove it").clicked() {
                    decided = Some(true);
                }
                if theme::outline(ui, "Keep it").clicked() {
                    decided = Some(false);
                }
            });
        });
        if dialog.should_close() {
            decided = decided.or(Some(false));
        }
        if let Some(confirmed) = decided {
            self.removing = None;
            if confirmed {
                // The backend must not hold files that are about to move.
                if matches!(self.page, Page::Handoff(_)) {
                    self.page = Page::Project;
                }
                self.watch_selection();
                self.send(Request::RemoveProject { project });
            }
        }
    }
}
