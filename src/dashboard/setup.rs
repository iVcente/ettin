//! The first start and the dialog that adds a project.

use super::project::tone_of;
use super::{Command, Dashboard, theme};
use crate::adapter::Model;
use crate::model::ModelChoice;
use crate::setup::{self, Agent, Choice};
use egui::{Id, Label, Modal, TextEdit, Ui};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use theme::Tone;

/// Returns what to show for a choice that is left to the agent program of `provider`.
pub(super) fn own_default(provider: &str) -> String {
    format!("{}'s default", setup::title(provider))
}

/// An agent on the setup page.
#[derive(Debug)]
struct Row {
    /// What was found.
    agent: Agent,
    /// Whether to use it.
    wanted: bool,
    /// The default model of its tasks.
    choice: ModelChoice,
}

/// The state of the setup page.
#[derive(Debug, Default)]
pub(super) struct SetupPage {
    /// Whether the search was started.
    started: bool,
    /// The agents, once they are known.
    rows: Option<Vec<Row>>,
}

impl SetupPage {
    /// Shows newly found `agents`. Those that work are chosen at first.
    pub(super) fn receive(&mut self, agents: Vec<Agent>) {
        let row = |agent: Agent| Row {
            wanted: agent.problem.is_none(),
            agent,
            choice: ModelChoice::default(),
        };
        self.rows = Some(agents.into_iter().map(row).collect());
    }

    /// Returns the chosen agents.
    fn choices(&self) -> BTreeMap<String, Choice> {
        let rows = self.rows.iter().flatten().filter(|row| row.wanted);
        rows.map(|row| {
            let choice = Choice {
                adapter: row.agent.adapter,
                model: row.choice.model.clone(),
                effort: row.choice.effort.clone(),
            };
            (row.agent.provider.to_owned(), choice)
        })
        .collect()
    }
}

/// The dialog that adds a project.
#[derive(Debug, Default)]
pub(super) struct ProjectDialog {
    /// The folder of the project.
    folder: String,
    /// The ID.
    id: String,
    /// The ID that was suggested last, to notice when a person has changed it.
    suggested: String,
    /// Whether handoffs of agents start without asking.
    automatic: bool,
    /// Where the chosen folder arrives while the system dialog is open.
    picked: Option<Receiver<Option<PathBuf>>>,
}

impl Dashboard {
    /// Draws the page of the first start.
    pub(super) fn show_setup(&mut self, ui: &mut Ui) {
        if !self.setup.started {
            self.setup.started = true;
            self.command(Command::FindAgents);
        }
        let mut save = false;
        let mut search = false;
        ui.set_max_width(720.0);
        theme::headline(ui, "Who works for you?");
        theme::note(
            ui,
            "ettin uses the accounts you are signed in with. No agent starts before you say yes.",
        );
        ui.add_space(8.0);
        if let Some(rows) = &mut self.setup.rows {
            for row in rows.iter_mut() {
                theme::on_card(ui, tone_of(row.agent.provider), |ui| show_agent(ui, row));
            }
            ui.add_space(8.0);
            let ready = rows.iter().any(|row| row.wanted);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(ready, |ui| {
                    save = theme::action(ui, "Save and start").clicked();
                });
                search = theme::outline(ui, "Look again").clicked();
            });
            theme::note(
                ui,
                "You can change everything later in the file config.toml.",
            );
        } else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Looking for agents on this computer");
            });
        }
        if search {
            self.setup.rows = None;
            self.command(Command::FindAgents);
        }
        if save {
            self.command(Command::SaveSettings(self.setup.choices()));
        }
    }

    /// Draws the dialog that adds a project, while it is open.
    pub(super) fn show_project_dialog(&mut self, context: &egui::Context) {
        let Some(dialog) = &mut self.adding else {
            return;
        };
        if let Some(result) = dialog
            .picked
            .as_ref()
            .and_then(|picked| picked.try_recv().ok())
        {
            dialog.picked = None;
            if let Some(folder) = result {
                dialog.folder = folder.display().to_string();
            }
        }
        let suggestion = setup::suggest_id(dialog.folder.trim().as_ref());
        if dialog.id == dialog.suggested {
            dialog.id.clone_from(&suggestion);
        }
        dialog.suggested = suggestion;
        let mut decided = None;
        let window = Modal::new(Id::unique("project")).frame(theme::dialog());
        let window = window.show(context, |ui| {
            Tone::Paper.apply(ui);
            ui.set_width(520.0);
            theme::title(ui, "Add a project", 28.0);
            ui.add_space(4.0);
            let label = ui.label(theme::strong("Folder", 17.0));
            ui.horizontal(|ui| {
                let field = theme::field(TextEdit::singleline(&mut dialog.folder));
                let field = field.desired_width(360.0);
                ui.add(field).labelled_by(label.id);
                let browse = ui.add_enabled_ui(dialog.picked.is_none(), |ui| theme::link(ui, "Browse"));
                if browse.inner.clicked() {
                    dialog.picked = Some(pick_folder());
                }
            });
            let label = ui.label(theme::strong("Name", 17.0));
            ui.add(theme::field(TextEdit::singleline(&mut dialog.id)).desired_width(360.0))
                .labelled_by(label.id);
            ui.add_space(6.0);
            let hint = "Whatever an agent adds here starts right away. Otherwise it waits for your OK. You can \
                change this later.";
            let title = "Start new handoffs without asking";
            if let Some(automatic) = theme::switch(ui, title, hint, dialog.automatic) {
                dialog.automatic = automatic;
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let ready = !dialog.folder.trim().is_empty() && !dialog.id.is_empty();
                ui.add_enabled_ui(ready, |ui| {
                    if theme::action(ui, "Add").clicked() {
                        decided = Some(true);
                    }
                });
                if theme::outline(ui, "Cancel").clicked() {
                    decided = Some(false);
                }
            });
        });
        if window.should_close() {
            decided = decided.or(Some(false));
        }
        if let Some(confirmed) = decided {
            let (id, folder) = (dialog.id.clone(), PathBuf::from(dialog.folder.trim()));
            let automatic = dialog.automatic;
            self.adding = None;
            if confirmed {
                self.command(Command::AddProject {
                    id,
                    folder,
                    automatic,
                });
            }
        }
    }
}

/// Opens the folder dialog of Windows on its own thread, so the window keeps drawing.
fn pick_folder() -> Receiver<Option<PathBuf>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        // If the window is gone, nobody needs the result.
        let _ = sender.send(rfd::FileDialog::new().pick_folder());
    });
    receiver
}

/// Draws one agent with its choices.
fn show_agent(ui: &mut Ui, row: &mut Row) {
    ui.set_width(ui.available_width());
    let found = row.agent.program.is_some();
    ui.add_enabled_ui(found, |ui| {
        theme::checkbox(ui, &mut row.wanted, theme::strong(row.agent.title, 20.0));
    });
    let state = row.agent.problem.as_deref();
    ui.add(Label::new(state.unwrap_or("Ready, signed in with a subscription")).wrap());
    if let Some(program) = &row.agent.program {
        theme::note(ui, program.display().to_string());
    }
    if !row.wanted {
        return;
    }
    let provider = row.agent.provider;
    let own = own_default(provider);
    ui.horizontal(|ui| {
        let models = &row.agent.models;
        choose_model(ui, provider, &own, models, &mut row.choice);
        ui.add_space(12.0);
        choose_effort(ui, provider, &own, models, &mut row.choice);
    });
    let hint = format!("With \"{own}\", the program uses its own settings.");
    theme::note(ui, hint);
}

/// Draws the choice of a model out of `models`. The `key` tells several of them apart, and `own` is
/// what to show while nothing is chosen.
pub(super) fn choose_model(
    ui: &mut Ui,
    key: &str,
    own: &str,
    models: &[Model],
    choice: &mut ModelChoice,
) {
    if models.is_empty() {
        // The agent didn't tell, for example because it is too old.
        let label = ui.label(theme::strong("Model", 17.0));
        let mut text = choice.model.clone().unwrap_or_default();
        let field = theme::field(TextEdit::singleline(&mut text)).hint_text(own);
        ui.add(field.desired_width(170.0)).labelled_by(label.id);
        choice.model = Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        return;
    }
    let names: Vec<&str> = models.iter().map(|model| model.name.as_str()).collect();
    choose(ui, "Model", key, own, &mut choice.model, &names);
}

/// Draws the choice of a reasoning effort that the chosen one of the `models` knows. The rest is like
/// in [`choose_model`].
pub(super) fn choose_effort(
    ui: &mut Ui,
    key: &str,
    own: &str,
    models: &[Model],
    choice: &mut ModelChoice,
) {
    let chosen = models
        .iter()
        .find(|model| Some(&model.name) == choice.model.as_ref());
    let efforts = match chosen.or(models.first()) {
        Some(model) => model.efforts.iter().map(String::as_str).collect(),
        None => vec!["low", "medium", "high", "xhigh"],
    };
    if chosen.is_some() {
        choice.effort = choice
            .effort
            .take()
            .filter(|effort| efforts.contains(&effort.as_str()));
    }
    choose(ui, "Effort", key, own, &mut choice.effort, &efforts);
}

/// Draws a list called `title` that sets `value` to one of `options`, or to nothing.
fn choose(
    ui: &mut Ui,
    title: &str,
    key: &str,
    own: &str,
    value: &mut Option<String>,
    options: &[&str],
) {
    let label = ui.label(theme::strong(title, 17.0));
    let shown = value.clone().unwrap_or_else(|| own.to_owned());
    let width = if ui.layout().is_horizontal() {
        230.0
    } else {
        ui.available_width()
    };
    let list = theme::list((title, key), &shown)
        .width(width)
        .truncate()
        .show_ui(ui, |ui| {
            ui.spacing_mut().interact_size.y = 34.0;
            ui.selectable_value(value, None, own);
            for option in options {
                ui.selectable_value(value, Some((*option).to_owned()), *option);
            }
        });
    let list = list.response.labelled_by(label.id);
    list.on_hover_cursor(egui::CursorIcon::PointingHand);
}
