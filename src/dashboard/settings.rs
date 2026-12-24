//! The settings: what a person can switch on and off.

use super::{Command, Connection, Dashboard, UpdateStage, theme};
use crate::ipc::Request;
use crate::update::Version;
use egui::Ui;

impl Dashboard {
    /// Draws the page with all settings.
    pub(super) fn show_settings(&mut self, ui: &mut Ui) {
        theme::title(ui, "Settings", 46.0);
        ui.add_space(12.0);
        ui.set_max_width(760.0);
        self.show_projects(ui);
        ui.add_space(16.0);
        theme::title(ui, "This computer", 24.0);
        let mut commands = Vec::new();
        self.show_computer_settings(ui, &mut commands);
        for command in commands {
            self.command(command);
        }
        ui.add_space(16.0);
        theme::title(ui, "The program", 24.0);
        self.show_program(ui);
    }

    /// Draws which projects start new handoffs by themselves.
    fn show_projects(&mut self, ui: &mut Ui) {
        if self.options.projects.is_empty() {
            return;
        }
        theme::title(ui, "Start new handoffs without asking", 24.0);
        theme::note(
            ui,
            "Whatever an agent adds to such a project starts right away, within the folders of that \
            project. Handoffs that already wait still need your OK.",
        );
        let online = self.is_online();
        for project in self.options.projects.clone() {
            let known = self.state.projects.get(&project);
            let automatic = known.is_some_and(|project| project.automatic);
            ui.add_enabled_ui(online, |ui| {
                if let Some(automatic) = theme::switch(ui, &project, "", automatic) {
                    self.send(Request::SetAutomatic { project, automatic });
                }
            });
        }
    }

    /// Draws what concerns the whole computer and adds what was changed to `commands`.
    fn show_computer_settings(&self, ui: &mut Ui, commands: &mut Vec<Command>) {
        let options = &self.options;
        let preferences = &options.preferences;
        ui.add_enabled_ui(options.starts_with_windows.is_some(), |ui| {
            let hint = if options.starts_with_windows.is_some() {
                "Agents can then add work even if you never opened this window."
            } else {
                "Only an installed ettin can do this."
            };
            let value = options.starts_with_windows.unwrap_or_default();
            if let Some(value) = theme::switch(ui, "Start with Windows", hint, value) {
                commands.push(Command::StartWithWindows(value));
            }
        });
        let mut changed = preferences.clone();
        let hint = "Closing the window leaves an icon next to the clock. Right-click it to quit.";
        let title = "Keep in tray when closed";
        let kept = theme::switch(ui, title, hint, changed.keep_in_tray);
        changed.keep_in_tray = kept.unwrap_or(changed.keep_in_tray);
        let hint = "Only while an agent works or waits for a time. The screen may turn off.";
        let title = "Keep the computer awake while there is work";
        let awake = theme::switch(ui, title, hint, changed.keep_awake);
        changed.keep_awake = awake.unwrap_or(changed.keep_awake);
        let hint = "Adds a short skill to Claude Code and Codex, so they understand \"use ettin\".";
        let title = "Tell agents about ettin";
        let told = theme::switch(ui, title, hint, changed.introduce_to_agents);
        changed.introduce_to_agents = told.unwrap_or(changed.introduce_to_agents);
        if changed != *preferences {
            commands.push(Command::SavePreferences(changed));
        }
    }

    /// Draws the version, updates and the button that stops everything.
    fn show_program(&mut self, ui: &mut Ui) {
        let (idle, text) = match &self.stage {
            UpdateStage::Unavailable => (false, "It isn't installed, so it isn't updated.".into()),
            UpdateStage::Checking => (false, "Looking for a new version.".to_owned()),
            UpdateStage::Latest => (true, "This is the latest version.".to_owned()),
            UpdateStage::Waiting(version) => (
                false,
                format!("Version {version} gets installed once no agent is working."),
            ),
            UpdateStage::Installing(version) => (false, format!("Installing {version}.")),
            UpdateStage::Installed(version) => (false, format!("Version {version} is installed.")),
            UpdateStage::Failed(reason) => (true, format!("The update didn't work: {reason}")),
        };
        theme::note(ui, format!("Version {}. {text}", Version::own()));
        ui.horizontal_wrapped(|ui| {
            if idle && theme::outline(ui, "Check for updates").clicked() {
                self.command(Command::CheckForUpdate);
            }
            let hint = "Settings, projects and all files of the handoffs.";
            let open = theme::outline(ui, "Open the data folder").on_hover_text(hint);
            if open.clicked() {
                self.command(Command::OpenFolder);
            }
            if self.connection == Connection::Running {
                let hint = "Finishes what is running and starts nothing new.";
                let stop = theme::outline(ui, "Stop after current work").on_hover_text(hint);
                if stop.clicked() {
                    self.send(Request::Drain);
                }
            }
        });
    }
}
