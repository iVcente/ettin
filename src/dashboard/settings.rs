//! The settings dialog: what a person can switch on and off.

use super::{Command, Connection, Dashboard, primary, theme, weak};
use crate::ipc::Request;
use egui::{Id, Label, Modal, RichText, ScrollArea, Stroke, Ui};

/// Draws a checkbox called `title` with a `hint` below. Returns the new value if it was clicked.
fn switch(ui: &mut Ui, title: &str, hint: &str, value: bool) -> Option<bool> {
    let mut value = value;
    // An empty box has the color of the dialog and needs an outline.
    ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, theme::WEAK);
    let changed = ui.checkbox(&mut value, title).changed();
    ui.add(Label::new(weak(hint).small()).wrap());
    ui.add_space(6.0);
    changed.then_some(value)
}

impl Dashboard {
    /// Draws the settings dialog while it is open.
    pub(super) fn show_settings(&mut self, context: &egui::Context) {
        if !self.showing_settings {
            return;
        }
        let height = context.content_rect().height();
        let mut close = false;
        let mut commands = Vec::new();
        let dialog = Modal::new(Id::unique("settings")).frame(theme::dialog());
        let dialog = dialog.show(context, |ui| {
            ui.set_width(520.0);
            ui.heading("Settings");
            ui.add_space(4.0);
            ScrollArea::vertical()
                .max_height(height - 160.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    self.show_computer_settings(ui, &mut commands);
                    self.show_project_settings(ui, &mut commands);
                });
            ui.add_space(8.0);
            close = primary(ui, "Close").clicked();
        });
        if close || dialog.should_close() {
            self.showing_settings = false;
        }
        for command in commands {
            self.command(command);
        }
    }

    /// Draws what concerns the whole computer and adds what was changed to `commands`.
    fn show_computer_settings(&self, ui: &mut Ui, commands: &mut Vec<Command>) {
        let options = &self.options;
        let preferences = &options.preferences;
        ui.label(RichText::new("This computer").strong());
        ui.add_enabled_ui(options.starts_with_windows.is_some(), |ui| {
            let hint = if options.starts_with_windows.is_some() {
                "Starts the scheduler when you sign in. An agent can then submit work even if you \
                never opened ettin."
            } else {
                "Only an installed ettin can do this."
            };
            let value = options.starts_with_windows.unwrap_or_default();
            if let Some(value) = switch(ui, "Start with Windows", hint, value) {
                commands.push(Command::StartWithWindows(value));
            }
        });
        let mut changed = preferences.clone();
        let hint = "Closing the window leaves an icon next to the clock. Right-click it to quit.";
        let kept = switch(ui, "Keep in tray when closed", hint, changed.keep_in_tray);
        changed.keep_in_tray = kept.unwrap_or(changed.keep_in_tray);
        let hint = "Only while an agent works or waits for a usage limit. The screen may turn off.";
        let title = "Keep the computer awake while there is work";
        let awake = switch(ui, title, hint, changed.keep_awake);
        changed.keep_awake = awake.unwrap_or(changed.keep_awake);
        let hint = "Adds a short skill to Claude Code and Codex, so they understand \"use ettin\" and \
            find its manual.";
        let title = "Tell agents about ettin";
        let told = switch(ui, title, hint, changed.introduce_to_agents);
        changed.introduce_to_agents = told.unwrap_or(changed.introduce_to_agents);
        if changed != *preferences {
            commands.push(Command::SavePreferences(changed));
        }
    }

    /// Draws the choice between approval and automatic start for every project.
    fn show_project_settings(&self, ui: &mut Ui, commands: &mut Vec<Command>) {
        ui.add_space(6.0);
        ui.label(RichText::new("Start new runs automatically").strong());
        let hint = "Without this, every run waits for your approval. With it, whatever an agent submits \
            to the project starts right away, within the folders and checks of its project file. Runs \
            that already wait still need your approval.";
        ui.add(Label::new(weak(hint).small()).wrap());
        if self.options.projects.is_empty() {
            ui.label(weak("There are no projects yet."));
        }
        let online = self.connection == Connection::Running;
        ui.add_enabled_ui(online, |ui| {
            ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, theme::WEAK);
            for project in &self.options.projects {
                let known = self.state.projects.get(project);
                let mut automatic = known.is_some_and(|project| project.automatic);
                if ui.checkbox(&mut automatic, project).changed() {
                    commands.push(Command::Send(Request::SetAutomatic {
                        project: project.clone(),
                        automatic,
                    }));
                }
            }
        });
        if !online {
            ui.label(weak("Start the scheduler to change this.").small());
        }
    }
}
