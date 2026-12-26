//! The form for a new handoff, and the one that changes a handoff that hasn't started.

use super::project::color_of;
use super::setup::{choose_effort, choose_model};
use super::timeline::{Click, Draft, Reveal, Use};
use super::{Command, Dashboard, Mood, Page, Tab, name_of, theme};
use crate::engine::Arrangement;
use crate::handoff;
use crate::ipc::Request;
use crate::model::{ModelChoice, Run, Task};
use crate::setup::Wish;
use egui::{CentralPanel, Frame, Margin, ScrollArea, Stroke, TextEdit, Ui, vec2};
use jiff::Timestamp;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use theme::Tone;

/// The height of the lists for the model and the effort.
const ROW: f32 = 44.0;

/// The name and the text of a chosen file, or what went wrong.
type Chosen = Result<(String, String), String>;

/// What a person can write and choose in the form.
#[derive(Debug, Clone, Default, PartialEq)]
struct Fields {
    /// What to call it.
    title: String,
    /// The instructions.
    brief: String,
    /// Who does it.
    provider: String,
    /// The model, as far as it isn't the usual one.
    choice: ModelChoice,
}

/// The state of the form.
#[derive(Debug)]
pub(super) struct Form {
    /// The run that is changed, or `None` for a new one.
    run: Option<String>,
    /// The number of its tasks.
    tasks: usize,
    /// The project.
    project: String,
    /// What is in the form.
    fields: Fields,
    /// What was in it before anything was changed.
    old: Fields,
    /// The place of a new handoff, while the timeline is open to choose it.
    pub(super) place: Option<Arrangement>,
    /// Whether the place gave it to another agent, so that the timeline asks for the model too.
    moved: bool,
    /// Where a chosen file arrives while the system dialog is open.
    chosen: Option<Receiver<Option<Chosen>>>,
    /// Whether it was sent and no answer came yet.
    pub(super) saving: bool,
}

impl Form {
    /// Creates a form with these `fields` for `project`.
    fn new(run: Option<String>, tasks: usize, project: &str, fields: Fields) -> Self {
        Self {
            run,
            tasks,
            project: project.to_owned(),
            old: fields.clone(),
            fields,
            place: None,
            moved: false,
            chosen: None,
            saving: false,
        }
    }

    /// Returns the complete handoff in the description, if it is one.
    fn whole(&self) -> Option<handoff::Handoff> {
        let looks_like_one = self.run.is_none() && self.fields.brief.contains("[[task]]");
        looks_like_one
            .then(|| handoff::parse(&self.fields.brief).ok())
            .flatten()
    }

    /// Returns what is still missing, or `None` if it can be saved.
    fn missing(&self) -> Option<&'static str> {
        if self.fields.title.trim().is_empty() {
            Some("It needs a name.")
        } else if self.fields.brief.trim().is_empty() {
            Some("It needs a description.")
        } else if self.fields.choice.model.is_none() {
            Some("It needs a model.")
        } else if self.fields.choice.effort.is_none() {
            Some("It needs an effort.")
        } else {
            None
        }
    }
}

impl Dashboard {
    /// Opens the form for a new handoff in `project`.
    pub(super) fn open_form(&mut self, project: &str) {
        let fields = Fields {
            provider: self.options.providers.first().cloned().unwrap_or_default(),
            ..Fields::default()
        };
        self.form = Some(Form::new(None, 1, project, fields));
        self.page = Page::Form;
    }

    /// Opens the panel of `run` with the form that changes it, if that is still possible.
    pub(super) fn edit(&mut self, run: &Run) {
        self.open_handoff(&run.id);
        self.tab = Tab::Change;
    }

    /// Returns what the form shows for `run`, whose first task is `task`.
    fn fields_of(run: &Run, task: &Task) -> Fields {
        Fields {
            title: run.title.clone(),
            brief: task.spec.brief.clone(),
            provider: task.spec.provider.clone(),
            choice: task.choice.clone(),
        }
    }

    /// Draws the form that changes `run`.
    pub(super) fn show_change(&mut self, ui: &mut Ui, run: &Run, now: Timestamp) {
        let Some(task) = run.tasks.first() else {
            return;
        };
        let current = Self::fields_of(run, task);
        // It is taken out, so that it can use the rest of the dashboard.
        let known = self.drafts.remove(&run.id);
        // Without any changes in the form it follows the handoff, which can move meanwhile.
        let known = known.filter(|form| form.fields != form.old || form.chosen.is_some());
        let id = run.id.clone();
        let count = run.tasks.len();
        let mut form =
            known.unwrap_or_else(|| Form::new(Some(id.clone()), count, &run.project, current));
        form.receive_file(|text| self.notice = Some(super::Notice::new(text, true)));
        if self.show_fields(ui, &mut form, now) {
            self.drafts.insert(id, form);
        } else {
            self.tab = Tab::Details;
        }
    }

    /// Draws the form for a new handoff, or the timeline that asks for its place.
    pub(super) fn show_form(&mut self, ui: &mut Ui, now: Timestamp) {
        // It is taken out, so that its page can use the rest of the dashboard.
        let Some(mut form) = self.form.take() else {
            self.page = Page::Project;
            return;
        };
        form.receive_file(|text| self.notice = Some(super::Notice::new(text, true)));
        let open = if form.place.is_some() {
            // The dialog about a time can change the place, so it needs the form.
            self.form = Some(form);
            self.show_placing(ui, now);
            return;
        } else {
            theme::scroll_page(ui, Tone::Calm, |ui| {
                theme::title(ui, format!("New handoff for {}", form.project), 46.0);
                ui.add_space(12.0);
                self.show_fields(ui, &mut form, now)
            })
        };
        if open {
            self.form = Some(form);
        } else {
            self.page = Page::Project;
        }
    }

    /// Draws the fields. Returns false if the form was given up.
    fn show_fields(&mut self, ui: &mut Ui, form: &mut Form, now: Timestamp) -> bool {
        let whole = form.whole();
        let wide = ui.available_width() > 720.0;
        let space = ui.spacing().item_spacing.x;
        ui.spacing_mut().item_spacing.x = 40.0;
        if form.tasks > 1 {
            theme::note(
                ui,
                format!(
                    "This handoff has {} steps with instructions of their own. You can only move it on the \
                    timeline. For anything else, remove it and add a new one.",
                    form.tasks
                ),
            );
            return true;
        }
        ui.columns(if wide { 2 } else { 1 }, |columns| {
            for column in columns.iter_mut() {
                column.spacing_mut().item_spacing.x = space;
            }
            show_text(&mut columns[0], form, whole.is_some());
            let side = columns.last_mut().expect("there is at least one column");
            match &whole {
                Some(whole) => theme::on_card(side, Tone::Paper, |ui| {
                    theme::title(ui, "This is a complete handoff", 22.0);
                    theme::note(
                        ui,
                        format!(
                            "It is called \u{201c}{}\u{201d}, belongs to {} and has {} steps. Who does it and \
                            when is part of it. You can read the plan before it starts.",
                            whole.title,
                            whole.project,
                            whole.tasks.len()
                        ),
                    );
                }),
                None => self.show_choices(side, form),
            }
        });
        ui.spacing_mut().item_spacing.x = space;
        ui.add_space(20.0);
        let missing = form.missing().filter(|_| whole.is_none());
        let changed = form.run.is_none() || form.fields != form.old;
        let ready = missing.is_none() && changed && self.is_online() && !form.saving;
        let mut open = true;
        ui.horizontal(|ui| {
            let text = match (&form.run, &whole) {
                (Some(_), _) => "Save",
                (None, Some(_)) => "Add to the queue",
                (None, None) => "Put it on the timeline",
            };
            ui.add_enabled_ui(ready, |ui| {
                if !theme::action(ui, text).clicked() {
                    return;
                }
                if form.run.is_some() {
                    self.save_changes(form);
                } else if whole.is_some() {
                    form.saving = true;
                    self.command(Command::AddText(form.fields.brief.clone()));
                } else {
                    let provider = &form.fields.provider;
                    form.place = Some(self.last_place(&form.project, provider, now));
                    // The empty ID is the one of the new clip.
                    self.reveal = Some(Reveal::Clip(String::new()));
                }
            });
            if theme::outline(ui, "Cancel").clicked() {
                open = false;
            }
            if let Some(missing) = missing {
                theme::note(ui, missing);
            }
        });
        open
    }

    /// Draws who does it.
    fn show_choices(&mut self, ui: &mut Ui, form: &mut Form) {
        ui.label(theme::strong("Who does it?", 19.0));
        let providers = self.options.providers.clone();
        ui.columns(providers.len().max(1), |columns| {
            for (ui, provider) in columns.iter_mut().zip(&providers) {
                let chosen = form.fields.provider == *provider;
                if self.show_agent_choice(ui, provider, chosen) && !chosen {
                    form.fields.provider.clone_from(provider);
                    // A model belongs to one agent.
                    form.fields.choice = ModelChoice::default();
                }
            }
        });
        ui.add_space(4.0);
        self.show_model_choice(ui, &mut form.fields);
    }

    /// Draws the choice of a model and an effort for the chosen agent.
    fn show_model_choice(&self, ui: &mut Ui, form: &mut Fields) {
        let models = self.models.get(&form.provider);
        let models = models.map_or(&[][..], Vec::as_slice);
        ui.columns(2, |columns| {
            for ui in columns.iter_mut() {
                ui.spacing_mut().interact_size.y = ROW;
            }
            let [left, right] = columns else {
                return;
            };
            let key = &form.provider;
            choose_model(left, key, None, models, &mut form.choice);
            choose_effort(right, key, None, models, &mut form.choice);
        });
    }

    /// Draws the button that picks `provider`. Returns true if it was clicked.
    fn show_agent_choice(&self, ui: &mut Ui, provider: &str, chosen: bool) -> bool {
        let own = color_of(provider).light;
        let (fill, edge, color, mood) = if chosen {
            (own, own, theme::INK, Mood::Awake)
        } else {
            (theme::VIOLET, own, theme::PAPER, Mood::Asleep)
        };
        let frame = Frame::new()
            .fill(fill)
            .stroke(Stroke::new(2.0, edge))
            .corner_radius(14)
            .inner_margin(Margin::symmetric(16, 10));
        let shown = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                self.art.head(ui, provider, mood, 56.0);
                ui.label(theme::strong(name_of(provider), 21.0).color(color));
            });
        });
        let name = name_of(provider);
        theme::clickable(ui, &shown.response, &name, chosen, (14, color)).clicked()
    }

    /// Draws the timeline on which a person puts the new handoff.
    fn show_placing(&mut self, ui: &mut Ui, now: Timestamp) {
        let Some(form) = &self.form else {
            return;
        };
        let project = form.project.clone();
        let draft = Draft {
            title: form.fields.title.trim().to_owned(),
            provider: form.fields.provider.clone(),
            place: form.place.clone().unwrap_or_default(),
        };
        let top = egui::Panel::top("question").show_separator_line(false);
        top.frame(theme::page(Tone::Loud)).show(ui, |ui| {
            Tone::Loud.apply(ui);
            let text = format!("Where does \u{201c}{}\u{201d} go?", draft.title);
            theme::title(ui, text, 40.0);
        });
        let frame = Frame::new().fill(theme::VIOLET);
        CentralPanel::default().frame(frame).show(ui, |ui| {
            Tone::Calm.apply(ui);
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                match self.show_lanes(ui, &project, Use::Place(&draft), now) {
                    Some(Click::Drop(_, provider, place)) => self.place_draft(provider, place),
                    Some(Click::Time(time)) => self.open_time(&project, Some(time)),
                    Some(Click::NewTime) => self.open_time(&project, None),
                    Some(Click::Clip(_) | Click::Beside) | None => {}
                }
                let below = Frame::new().inner_margin(Margin::symmetric(44, 24));
                below.show(ui, |ui| self.show_placed(ui, &draft));
            });
        });
    }

    /// Remembers where a person dropped the new handoff.
    fn place_draft(&mut self, provider: String, place: Arrangement) {
        let Some(form) = &mut self.form else {
            return;
        };
        if form.fields.provider != provider {
            form.fields.provider = provider;
            // A model belongs to one agent.
            form.fields.choice = ModelChoice::default();
            form.moved = true;
        }
        form.place = Some(place);
    }

    /// Draws how to place the handoff and the buttons that end it.
    fn show_placed(&mut self, ui: &mut Ui, draft: &Draft) {
        for text in [
            "Drag it to where it belongs. The handoffs of one row run one after the other.",
            "Drag it to the row below to run it at the same time. Below another handoff, it starts together \
            with that one.",
        ] {
            ui.label(theme::strong(text, 17.0));
        }
        if draft.place.rows.values().any(|row| *row > 0) {
            theme::note(
                ui,
                "Handoffs that change the same files at the same time can get in each other's way.",
            );
        }
        ui.add_space(12.0);
        let moved = self.form.as_ref().filter(|form| form.moved);
        if let Some(mut fields) = moved.map(|form| form.fields.clone()) {
            ui.scope(|ui| {
                ui.set_max_width(464.0);
                self.show_model_choice(ui, &mut fields);
            });
            ui.add_space(12.0);
            if let Some(form) = &mut self.form {
                form.fields = fields;
            }
        }
        let missing = self.form.as_ref().and_then(Form::missing);
        let ready = missing.is_none()
            && self.is_online()
            && self.form.as_ref().is_some_and(|form| !form.saving);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(ready, |ui| {
                if theme::action(ui, "Add it here").clicked() {
                    self.add_draft(draft);
                }
            });
            if theme::outline(ui, "Back").clicked()
                && let Some(form) = &mut self.form
            {
                form.place = None;
                form.moved = false;
            }
            if let Some(missing) = missing {
                theme::note(ui, missing);
            }
        });
    }

    /// Sends the new handoff. Its form closes once the answer is there.
    fn add_draft(&mut self, draft: &Draft) {
        let Some(form) = &mut self.form else {
            return;
        };
        form.saving = true;
        let wish = Wish {
            project: form.project.clone(),
            title: draft.title.clone(),
            brief: form.fields.brief.trim().to_owned(),
            provider: form.fields.provider.clone(),
            after: draft.place.after.clone(),
            choice: form.fields.choice.clone(),
        };
        self.command(Command::Add(wish, draft.place.clone()));
    }

    /// Sends what was changed in the form. It closes once the answer is there.
    fn save_changes(&mut self, form: &mut Form) {
        let known = form.run.as_ref().and_then(|id| self.state.runs.get(id));
        let Some((run, task)) = known.and_then(|run| Some((run, run.tasks.first()?))) else {
            return;
        };
        let (fields, old) = (&form.fields, &form.old);
        let mut requests = Vec::new();
        let moves = fields.provider != old.provider;
        if moves {
            requests.push(Request::HandOver {
                run: run.id.clone(),
                task: task.spec.id.clone(),
                provider: fields.provider.clone(),
            });
        }
        // Another agent starts with its usual model, so this has to come after that.
        let chooses = moves || fields.choice != old.choice;
        requests.push(Request::Revise {
            run: run.id.clone(),
            title: fields.title.trim().to_owned(),
            brief: fields.brief.trim().to_owned(),
            choice: chooses.then(|| fields.choice.clone()),
        });
        let id = run.id.clone();
        form.saving = true;
        self.choices.remove(&id);
        self.change(requests);
    }
}

impl Form {
    /// Takes in a chosen file, and passes on what went wrong with it.
    fn receive_file(&mut self, report: impl FnOnce(String)) {
        let chosen = self.chosen.as_ref();
        let Some(result) = chosen.and_then(|chosen| chosen.try_recv().ok()) else {
            return;
        };
        self.chosen = None;
        match result {
            None => {}
            Some(Ok((name, text))) => {
                self.fields.brief = text;
                if self.fields.title.trim().is_empty() {
                    self.fields.title = name;
                }
            }
            Some(Err(problem)) => report(problem),
        }
    }
}

/// Draws the name and the description. For a `whole` handoff the name is part of it.
fn show_text(ui: &mut Ui, form: &mut Form, whole: bool) {
    if !whole {
        let label = ui.label(theme::strong("Name", 19.0));
        let field = theme::field(TextEdit::singleline(&mut form.fields.title));
        ui.add(field.desired_width(f32::INFINITY))
            .labelled_by(label.id);
        ui.add_space(8.0);
    }
    let label = ui.horizontal(|ui| {
        let label = ui.label(theme::strong("Description", 19.0));
        theme::from_right(ui, |ui| {
            ui.add_enabled_ui(form.chosen.is_none(), |ui| {
                if theme::link(ui, "Choose a file instead").clicked() {
                    form.chosen = Some(choose_file());
                }
            });
        });
        label
    });
    let field = TextEdit::multiline(&mut form.fields.brief).desired_rows(13);
    let hint = "What to do, what to leave alone, and how to tell that it's done. You can paste a \
        whole handoff.";
    let field = theme::field(field)
        .hint_text(hint)
        .min_size(vec2(0.0, 300.0));
    // On a page that scrolls itself there is always enough room for it.
    let area = ScrollArea::vertical().min_scrolled_height(330.0);
    area.max_height(330.0).show(ui, |ui| {
        ui.add(field.desired_width(f32::INFINITY))
            .labelled_by(label.inner.id);
    });
}

/// Opens the file dialog of Windows on its own thread and reads the chosen file.
fn choose_file() -> Receiver<Option<Chosen>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let dialog = rfd::FileDialog::new().add_filter("Text", &["md", "txt", "toml"]);
        let file = dialog.add_filter("All files", &["*"]).pick_file();
        // If the window is gone, nobody needs the result.
        let _ = sender.send(file.map(read_file));
    });
    receiver
}

/// Returns the name and the text of the file at `path`.
fn read_file(path: PathBuf) -> Chosen {
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("{} can't be used: {error}", path.display()))?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    Ok((name.into_owned(), text))
}
