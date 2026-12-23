//! The first start and the dialog that adds a project.

use super::{Command, Dashboard, dot, primary, theme, weak};
use crate::config::AdapterKind;
use crate::setup::{self, Agent, Choice};
use egui::{ComboBox, Id, Label, Modal, RichText, ScrollArea, Stroke, TextEdit, Ui};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;

/// What to show for a choice that is left to the agent program.
const USUAL: &str = "usual";

/// An agent on the setup page.
#[derive(Debug)]
struct Row {
    /// What was found.
    agent: Agent,
    /// Whether to use it.
    wanted: bool,
    /// The model. Empty means the usual one.
    model: String,
    /// The reasoning effort. Empty means the usual one.
    effort: String,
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
            model: String::new(),
            effort: String::new(),
        };
        self.rows = Some(agents.into_iter().map(row).collect());
    }

    /// Returns the chosen agents.
    fn choices(&self) -> BTreeMap<String, Choice> {
        let given = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let rows = self.rows.iter().flatten().filter(|row| row.wanted);
        rows.map(|row| {
            let choice = Choice {
                adapter: row.agent.adapter,
                model: given(&row.model),
                effort: given(&row.effort),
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
        ScrollArea::vertical().show(ui, |ui| {
            ui.set_max_width(640.0);
            ui.add_space(16.0);
            ui.heading("Welcome to ettin");
            ui.add(Label::new(weak("Choose the agents that may work for you. ettin uses the accounts you are signed in with, and no agent starts before you approve its work.")).wrap());
            ui.add_space(8.0);
            let Some(rows) = &mut self.setup.rows else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Looking for agents on this computer");
                });
                return;
            };
            for row in rows.iter_mut() {
                theme::card().show(ui, |ui| show_agent(ui, row));
            }
            ui.add_space(8.0);
            let ready = rows.iter().any(|row| row.wanted);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(ready, |ui| save = primary(ui, "Save and start").clicked());
                search = ui.button("Look again").clicked();
            });
            ui.add(Label::new(weak("You can change everything later in the file config.toml.")).wrap());
        });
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
            ui.set_width(520.0);
            ui.heading("Add a project");
            ui.add_space(4.0);
            let label = ui.label(weak("Folder").small());
            ui.horizontal(|ui| {
                let field = TextEdit::singleline(&mut dialog.folder).desired_width(400.0);
                ui.add(field).labelled_by(label.id);
                let browse = ui.add_enabled(dialog.picked.is_none(), egui::Button::new("Browse"));
                if browse.clicked() {
                    dialog.picked = Some(pick_folder());
                }
            });
            let label = ui.label(weak("Name in handoffs").small());
            ui.add(TextEdit::singleline(&mut dialog.id).desired_width(400.0))
                .labelled_by(label.id);
            ui.add(Label::new(weak("Agents can then work in this folder, but only after you approve a run. Add the commands that check their work to the project file afterwards.")).wrap());
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let ready = !dialog.folder.trim().is_empty() && !dialog.id.is_empty();
                ui.add_enabled_ui(ready, |ui| {
                    if primary(ui, "Add").clicked() {
                        decided = Some(true);
                    }
                });
                if ui.button("Cancel").clicked() {
                    decided = Some(false);
                }
            });
        });
        if window.should_close() {
            decided = decided.or(Some(false));
        }
        if let Some(confirmed) = decided {
            let (id, folder) = (dialog.id.clone(), PathBuf::from(dialog.folder.trim()));
            self.adding = None;
            if confirmed {
                self.command(Command::AddProject { id, folder });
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
        // An empty box has the color of the card and needs an outline.
        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, theme::WEAK);
        ui.checkbox(&mut row.wanted, RichText::new(row.agent.title).strong());
    });
    ui.horizontal_wrapped(|ui| {
        let (color, text) = match &row.agent.problem {
            None => (theme::SUCCESS, "ready, signed in with a subscription"),
            Some(problem) => (theme::WARNING, problem.as_str()),
        };
        dot(ui, color);
        ui.label(text);
    });
    if let Some(program) = &row.agent.program {
        ui.add(Label::new(weak(program.display().to_string()).small()).truncate());
    }
    if !row.wanted {
        return;
    }
    let provider = row.agent.provider;
    ui.horizontal(|ui| {
        let label = ui.label(weak("Model"));
        match models(row.agent.adapter) {
            [] => {
                let field = TextEdit::singleline(&mut row.model).hint_text(USUAL);
                ui.add(field.desired_width(140.0)).labelled_by(label.id);
            }
            models => choose(ui, &format!("{provider} model"), &mut row.model, models),
        }
        ui.add_space(12.0);
        ui.label(weak("Effort"));
        let efforts = ["low", "medium", "high", "xhigh"];
        choose(ui, &format!("{provider} effort"), &mut row.effort, &efforts);
    });
}

/// Returns the lasting model names of an agent. Without any, a person has to type one.
fn models(kind: AdapterKind) -> &'static [&'static str] {
    match kind {
        AdapterKind::Claude => &["opus", "sonnet", "haiku"],
        AdapterKind::Codex | AdapterKind::Fake => &[],
    }
}

/// Draws a list that sets `value` to one of `options`, or to nothing.
fn choose(ui: &mut Ui, name: &str, value: &mut String, options: &[&str]) {
    let shown = if value.is_empty() {
        USUAL
    } else {
        value.as_str()
    };
    ComboBox::from_id_salt(name)
        .selected_text(shown.to_owned())
        .width(110.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(value, String::new(), USUAL);
            for option in options {
                ui.selectable_value(value, (*option).to_owned(), *option);
            }
        });
}
