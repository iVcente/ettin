//! The form for a new handoff, which also changes one that hasn't started.

use super::mentions::quoted;
use super::project::color_of;
use super::setup::{choose_effort, choose_model};
use super::timeline::{Click, Extra};
use super::{Command, Dashboard, Mood, Page, clock_time, name_of, theme};
use crate::engine::Arrangement;
use crate::handoff;
use crate::ipc::Request;
use crate::model::{ModelChoice, Run};
use crate::setup::Wish;
use egui::{
    Align, Align2, CentralPanel, Frame, Layout, Margin, ScrollArea, Stroke, TextEdit, Ui, vec2,
};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use theme::Tone;

/// How many other handoffs are named before the rest is only counted.
const NAMED: usize = 3;

/// How many days ahead a handoff can start.
const DAYS: usize = 14;

/// The height of the row with the day and the time.
const ROW: f32 = 44.0;

/// When a handoff starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    /// Once its agent is free.
    Soon,
    /// Once other handoffs are done.
    After,
    /// At a time.
    At,
}

/// The name and the text of a chosen file, or what went wrong.
type Chosen = Result<(String, String), String>;

/// The state of the form.
#[derive(Debug)]
pub(super) struct Form {
    /// The run that is changed, or `None` for a new one.
    run: Option<String>,
    /// The number of its tasks.
    tasks: usize,
    /// The project.
    project: String,
    /// What to call it.
    title: String,
    /// The instructions.
    brief: String,
    /// Who does it.
    provider: String,
    /// When it starts.
    when: When,
    /// The runs that come first.
    pub(super) after: Vec<String>,
    /// The run that comes first and whose work it checks, if it does.
    checks: Option<String>,
    /// Whether it runs next to others.
    parallel: bool,
    /// The model, as far as it isn't the usual one.
    choice: ModelChoice,
    /// The choice of the model before anything was changed.
    old_choice: ModelChoice,
    /// The day it starts, counted from today.
    day: usize,
    /// The time of that day.
    time: String,
    /// Whether the timeline is open to pick what comes first.
    picking: bool,
    /// Where a chosen file arrives while the system dialog is open.
    chosen: Option<Receiver<Option<Chosen>>>,
    /// Whether it was sent and no answer came yet.
    pub(super) saving: bool,
}

impl Form {
    /// Returns the local day that is `days` after the one of `now`.
    fn date(now: Timestamp, days: usize) -> Date {
        let today = TimeZone::system().to_datetime(now).date();
        (0..days).fold(today, |day, _| day.tomorrow().unwrap_or(day))
    }

    /// Returns the chosen time, or what is wrong with it.
    fn start(&self, now: Timestamp) -> Result<Timestamp, &'static str> {
        let wrong = "Write the time like 23:00.";
        let (hour, minute) = self.time.trim().split_once(':').ok_or(wrong)?;
        let number = |text: &str| text.parse::<i8>().map_err(|_| wrong);
        let time = jiff::civil::Time::new(number(hour)?, number(minute)?, 0, 0);
        let day = Self::date(now, self.day).to_datetime(time.map_err(|_| wrong)?);
        let at = TimeZone::system().to_timestamp(day).map_err(|_| wrong)?;
        if at <= now {
            return Err("That time is already over.");
        }
        Ok(at)
    }

    /// Returns the complete handoff in the description, if it is one.
    fn whole(&self) -> Option<handoff::Handoff> {
        let looks_like_one = self.run.is_none() && self.brief.contains("[[task]]");
        looks_like_one
            .then(|| handoff::parse(&self.brief).ok())
            .flatten()
    }

    /// Returns what is still missing, or `None` if it can be saved.
    fn missing(&self, now: Timestamp) -> Option<&'static str> {
        if self.title.trim().is_empty() {
            Some("It needs a name.")
        } else if self.brief.trim().is_empty() {
            Some("It needs a description.")
        } else if self.when == When::At {
            self.start(now).err()
        } else {
            None
        }
    }
}

impl Dashboard {
    /// Opens the form for a new handoff in `project`.
    pub(super) fn open_form(&mut self, project: &str) {
        self.form = Some(Form {
            run: None,
            tasks: 1,
            project: project.to_owned(),
            title: String::new(),
            brief: String::new(),
            provider: self.options.providers.first().cloned().unwrap_or_default(),
            when: When::Soon,
            after: Vec::new(),
            checks: None,
            parallel: false,
            choice: ModelChoice::default(),
            old_choice: ModelChoice::default(),
            day: 0,
            time: "23:00".to_owned(),
            picking: false,
            chosen: None,
            saving: false,
        });
        self.page = Page::Form;
    }

    /// Opens the form for a new handoff that checks the work of `run`.
    pub(super) fn open_check(&mut self, run: &Run) {
        let Some(task) = run.tasks.last() else {
            return;
        };
        self.open_form(&run.project);
        let mut providers = self.options.providers.iter();
        let other = providers.find(|name| **name != task.spec.provider);
        let other = other.unwrap_or(&task.spec.provider).clone();
        if let Some(form) = &mut self.form {
            form.title = format!("Check: {}", run.title);
            form.brief = format!(
                "Check the work of the handoff \"{}\". Look at the files, compare them with its \
                instructions below, and report everything that is wrong or missing. Change nothing.\n\n\
                ## Its instructions\n\n{}",
                run.title,
                task.spec.brief.trim()
            );
            form.provider = other;
            form.when = When::After;
            form.after = vec![run.id.clone()];
            form.checks = Some(run.id.clone());
            form.parallel = run.parallel;
        }
    }

    /// Opens the form for `run`, or everything about it if it has started.
    pub(super) fn edit(&mut self, run: &Run) {
        let Some(task) = run.tasks.first().filter(|_| !run.has_started()) else {
            self.open_handoff(&run.id);
            return;
        };
        let now = self.clock.now();
        let start = run.start_at.filter(|at| *at > now);
        let day = start.and_then(|at| {
            let day = TimeZone::system().to_datetime(at).date();
            (0..DAYS).find(|days| Form::date(now, *days) == day)
        });
        let checked = task
            .spec
            .reviews
            .as_ref()
            .and_then(|name| name.split_once('/'));
        let checks = |id: &str| checked.is_some_and(|(other, _)| other == id);
        // Finished runs don't matter any more, except for the one whose work is checked.
        let open = |id: &&String| {
            checks(id.as_str()) || !self.state.runs.get(*id).is_some_and(Run::is_done)
        };
        let after: Vec<String> = run.after.iter().filter(open).cloned().collect();
        let default = self.options.defaults.get(&task.spec.provider);
        let default = default.cloned().unwrap_or_default();
        let choice = ModelChoice {
            model: task
                .choice
                .model
                .clone()
                .filter(|own| default.model.as_ref() != Some(own)),
            effort: task
                .choice
                .effort
                .clone()
                .filter(|own| default.effort.as_ref() != Some(own)),
        };
        self.form = Some(Form {
            run: Some(run.id.clone()),
            tasks: run.tasks.len(),
            project: run.project.clone(),
            title: run.title.clone(),
            brief: task.spec.brief.clone(),
            provider: task.spec.provider.clone(),
            when: if start.is_some() {
                When::At
            } else if after.is_empty() {
                When::Soon
            } else {
                When::After
            },
            checks: after.iter().find(|id| checks(id)).cloned(),
            parallel: run.parallel,
            old_choice: choice.clone(),
            choice,
            after,
            day: day.unwrap_or_default(),
            time: start.map_or_else(|| "23:00".to_owned(), clock_time),
            picking: false,
            chosen: None,
            saving: false,
        });
        self.page = Page::Form;
    }

    /// Draws the form, or the timeline that picks what comes first.
    pub(super) fn show_form(&mut self, ui: &mut Ui, now: Timestamp) {
        // It is taken out, so that its page can use the rest of the dashboard.
        let Some(mut form) = self.form.take() else {
            self.go_back();
            return;
        };
        form.receive_file(|text| self.notice = Some(super::Notice::new(text, true)));
        let open = if form.picking {
            self.show_picking(ui, &mut form, now)
        } else {
            theme::scroll_page(ui, Tone::Calm, |ui| self.show_fields(ui, &mut form, now))
        };
        if open {
            self.form = Some(form);
        } else {
            self.go_back();
        }
    }

    /// Draws the fields. Returns false if the form was given up.
    fn show_fields(&mut self, ui: &mut Ui, form: &mut Form, now: Timestamp) -> bool {
        let title = match &form.run {
            Some(id) => format!("Change \u{201c}{}\u{201d}", self.title_of(id)),
            None => format!("New handoff for {}", form.project),
        };
        theme::title(ui, title, 46.0);
        ui.add_space(12.0);
        let whole = form.whole();
        let wide = ui.available_width() > 720.0;
        let space = ui.spacing().item_spacing.x;
        ui.spacing_mut().item_spacing.x = 40.0;
        ui.columns(if wide { 2 } else { 1 }, |columns| {
            for column in columns.iter_mut() {
                column.spacing_mut().item_spacing.x = space;
            }
            if form.tasks > 1 {
                theme::note(
                    &mut columns[0],
                    format!(
                        "This handoff has {} steps with instructions of their own. You can change when it \
                        starts. For anything else, remove it and add a new one.",
                        form.tasks
                    ),
                );
            } else {
                show_text(&mut columns[0], form, whole.is_some());
            }
            let side = columns.last_mut().expect("there is at least one column");
            match &whole {
                Some(whole) => theme::on_card(side, |ui| {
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
                None => self.show_choices(side, form, now),
            }
        });
        ui.spacing_mut().item_spacing.x = space;
        ui.add_space(20.0);
        let missing = if whole.is_some() {
            None
        } else {
            form.missing(now)
        };
        let picks = form.when == When::After && form.checks.is_none() && whole.is_none();
        let ready = missing.is_none() && self.is_online() && !form.saving;
        let mut open = true;
        ui.horizontal(|ui| {
            let text = match (picks, &form.run) {
                (true, _) => "Pick on the timeline",
                (_, None) => "Add to the queue",
                (_, Some(_)) => "Save",
            };
            ui.add_enabled_ui(ready, |ui| {
                if theme::action(ui, text).clicked() {
                    if picks {
                        form.picking = true;
                    } else if whole.is_some() {
                        form.saving = true;
                        self.command(Command::AddText(form.brief.clone()));
                    } else {
                        self.save_form(form, now);
                    }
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

    /// Draws who does it and when.
    fn show_choices(&mut self, ui: &mut Ui, form: &mut Form, now: Timestamp) {
        let agent = name_of(&form.provider);
        if form.tasks == 1 {
            ui.label(theme::strong("Who does it?", 19.0));
            let providers = self.options.providers.clone();
            ui.columns(providers.len().max(1), |columns| {
                for (ui, provider) in columns.iter_mut().zip(&providers) {
                    let chosen = form.provider == *provider;
                    if self.show_agent_choice(ui, provider, chosen) && !chosen {
                        form.provider.clone_from(provider);
                        // A model belongs to one agent.
                        form.choice = ModelChoice::default();
                    }
                }
            });
            ui.add_space(4.0);
            self.show_model_choice(ui, form);
            ui.add_space(16.0);
        }
        if let Some(checked) = &form.checks {
            ui.label(theme::strong("When?", 19.0));
            let text = format!(
                "Once {} is done. It only reads. If it finds a problem, that work goes back once to be \
                fixed.",
                quoted(&self.title_of(checked))
            );
            // Columns stretch every line of a text otherwise.
            ui.with_layout(Layout::top_down(Align::Min), |ui| theme::note(ui, text));
            self.show_parallel(ui, form);
            return;
        }
        ui.label(theme::strong("When?", 19.0));
        let after = match form.after.as_slice() {
            [] => "Pick them on the timeline".to_owned(),
            [one] => format!("After \u{201c}{}\u{201d}", self.title_of(one)),
            several => format!("After {} others", several.len()),
        };
        for (when, title, hint) in [
            (
                When::Soon,
                "As soon as possible",
                if form.parallel {
                    "It starts right away".to_owned()
                } else {
                    format!("When {agent} is free")
                },
            ),
            (When::After, "After other handoffs", after),
            (
                When::At,
                "At a time",
                "Tonight, tomorrow or another day".to_owned(),
            ),
        ] {
            if theme::option(ui, title, &hint, form.when == when) {
                form.when = when;
            }
        }
        if form.when == When::At {
            ui.horizontal(|ui| {
                // The list and the field next to it have the same height.
                ui.set_min_height(ROW);
                ui.spacing_mut().interact_size.y = ROW;
                let name = |days: usize| match days {
                    0 => "Today".to_owned(),
                    1 => "Tomorrow".to_owned(),
                    _ => Form::date(now, days).strftime("%a %-d %b").to_string(),
                };
                let shown = name(form.day);
                let list = theme::list("day", &shown).width(150.0);
                list.show_ui(ui, |ui| {
                    ui.spacing_mut().interact_size.y = 34.0;
                    for day in 0..DAYS {
                        ui.selectable_value(&mut form.day, day, name(day));
                    }
                });
                let label = ui.label("at");
                let field = theme::field(TextEdit::singleline(&mut form.time));
                let field = field.min_size(vec2(0.0, ROW)).align(Align2::LEFT_CENTER);
                ui.add(field.desired_width(80.0)).labelled_by(label.id);
            });
        }
        self.show_parallel(ui, form);
    }

    /// Draws the choice whether the handoff runs next to others, and names those that are in danger.
    fn show_parallel(&self, ui: &mut Ui, form: &mut Form) {
        let agent = name_of(&form.provider);
        let mut hint = format!(
            "It doesn't wait until {agent} is free or a folder isn't in use. Plan it so that it doesn't \
            change the same files as another one."
        );
        let runs = self.runs_of(&form.project).into_iter();
        let others = runs.filter(|run| {
            let comes_first = form.when == When::After && form.after.contains(&run.id);
            !run.is_over() && Some(&run.id) != form.run.as_ref() && !comes_first
        });
        let others: Vec<String> = others.map(|run| quoted(&run.title)).collect();
        // A handoff that checks another one changes nothing.
        if form.parallel && form.checks.is_none() && !others.is_empty() {
            let more = others.len().saturating_sub(NAMED);
            let mut names = others[..others.len().min(NAMED)].join(", ");
            if more > 0 {
                names.push_str(&format!(" and {more} more"));
            }
            hint.push_str(&format!(" Not done yet in this project: {names}."));
        }
        ui.add_space(6.0);
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            let title = "Run at the same time as others";
            if let Some(parallel) = theme::switch(ui, title, &hint, form.parallel) {
                form.parallel = parallel;
            }
        });
    }

    /// Draws the choice of a model and an effort for the chosen agent.
    fn show_model_choice(&self, ui: &mut Ui, form: &mut Form) {
        let models = self.models.get(&form.provider);
        let models = models.map_or(&[][..], Vec::as_slice);
        let default = self.options.defaults.get(&form.provider);
        let own = |known: Option<&String>| match known {
            Some(name) => format!("Default ({name})"),
            None => "Default".to_owned(),
        };
        let model = own(default.and_then(|known| known.model.as_ref()));
        let effort = own(default.and_then(|known| known.effort.as_ref()));
        ui.columns(2, |columns| {
            for ui in columns.iter_mut() {
                ui.spacing_mut().interact_size.y = ROW;
            }
            let [left, right] = columns else {
                return;
            };
            let key = &form.provider;
            choose_model(left, key, &model, models, &mut form.choice);
            choose_effort(right, key, &effort, models, &mut form.choice);
        });
    }

    /// Draws the button that picks `provider`. Returns true if it was clicked.
    fn show_agent_choice(&self, ui: &mut Ui, provider: &str, chosen: bool) -> bool {
        let (fill, edge, color, mood) = if chosen {
            let own = color_of(provider);
            (own, own, theme::INK, Mood::Awake)
        } else {
            (theme::VIOLET, theme::LINE, theme::PAPER, Mood::Asleep)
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

    /// Draws the timeline that picks what comes first. Returns false if the form was given up.
    fn show_picking(&mut self, ui: &mut Ui, form: &mut Form, now: Timestamp) -> bool {
        let title = form.title.clone();
        let top = egui::Panel::top("question").show_separator_line(false);
        top.frame(theme::page(Tone::Loud)).show(ui, |ui| {
            Tone::Loud.apply(ui);
            let text = format!("What has to be done before \u{201c}{title}\u{201d}?");
            theme::title(ui, text, 40.0);
        });
        let extra = Extra {
            run: form.run.clone(),
            title: form.title.clone(),
            provider: form.provider.clone(),
            after: form.after.clone(),
            parallel: form.parallel,
        };
        let frame = Frame::new().fill(theme::VIOLET);
        CentralPanel::default().frame(frame).show(ui, |ui| {
            Tone::Calm.apply(ui);
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let project = form.project.clone();
                if let Some(Click::Clip(id)) = self.show_lanes(ui, &project, Some(&extra), now)
                    && Some(&id) != form.run.as_ref()
                {
                    match form.after.iter().position(|other| *other == id) {
                        Some(index) => drop(form.after.remove(index)),
                        None => form.after.push(id),
                    }
                }
                let below = Frame::new().inner_margin(Margin::symmetric(44, 24));
                below.show(ui, |ui| self.show_picked(ui, form, now));
            });
        });
        true
    }

    /// Draws what was picked and the buttons that end the picking.
    fn show_picked(&mut self, ui: &mut Ui, form: &mut Form, now: Timestamp) {
        let names: Vec<String> = form
            .after
            .iter()
            .map(|id| format!("\u{201c}{}\u{201d}", self.title_of(id)))
            .collect();
        let text = if names.is_empty() {
            "Click the handoffs that come first.".to_owned()
        } else {
            format!("It starts once {} is done.", names.join(" and "))
        };
        theme::title(ui, text, 26.0);
        theme::note(
            ui,
            "Click a handoff to add it or take it away. Yellow ones come first.",
        );
        ui.add_space(8.0);
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let text = if form.run.is_some() {
                "Save"
            } else {
                "Add to the queue"
            };
            let ready = !form.after.is_empty() && self.is_online() && !form.saving;
            ui.add_enabled_ui(ready, |ui| {
                if theme::action(ui, text).clicked() {
                    self.save_form(form, now);
                }
            });
            if theme::outline(ui, "Back").clicked() {
                form.picking = false;
            }
        });
    }

    /// Sends the form. It closes once the answer is there.
    fn save_form(&mut self, form: &mut Form, now: Timestamp) {
        let start_at = match form.when {
            When::At => form.start(now).ok(),
            When::Soon | When::After => None,
        };
        let after = match form.when {
            When::After => form.after.clone(),
            When::Soon | When::At => Vec::new(),
        };
        let checked = form.checks.clone();
        let (title, brief) = (form.title.trim().to_owned(), form.brief.trim().to_owned());
        form.saving = true;
        let Some(id) = &form.run else {
            let last = |id: String| {
                let task = self.state.runs.get(&id)?.tasks.last()?;
                Some(format!("{id}/{}", task.spec.id))
            };
            self.command(Command::Add(Wish {
                project: form.project.clone(),
                title,
                brief,
                provider: form.provider.clone(),
                after,
                start_at,
                parallel: form.parallel,
                checks: checked.and_then(last),
                choice: form.choice.clone(),
            }));
            return;
        };
        let mut requests = Vec::new();
        if let Some(run) = self.state.runs.get(id)
            && let [task] = run.tasks.as_slice()
        {
            let moves = task.spec.provider != form.provider;
            if moves {
                requests.push(Request::HandOver {
                    run: id.clone(),
                    task: task.spec.id.clone(),
                    provider: form.provider.clone(),
                });
            }
            // Another agent starts with its usual model, so this has to come after that.
            let chooses = moves || form.choice != form.old_choice;
            if chooses || run.title != title || task.spec.brief != brief {
                self.choices.remove(id);
                requests.push(Request::Revise {
                    run: id.clone(),
                    title,
                    brief,
                    choice: chooses.then(|| form.choice.clone()),
                });
            }
        }
        let changed = |run: &Run| run.parallel != form.parallel;
        let arranged = Request::Arrange {
            run: id.clone(),
            place: Arrangement {
                after,
                start_at,
                checks: checked,
                order: Vec::new(),
            },
        };
        requests.push(arranged);
        // This comes last, because the run may start with it.
        if self.state.runs.get(id).is_some_and(changed) {
            requests.push(Request::SetParallel {
                run: id.clone(),
                parallel: form.parallel,
            });
        }
        self.command(Command::Change(requests));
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
                self.brief = text;
                if self.title.trim().is_empty() {
                    self.title = name;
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
        let field = theme::field(TextEdit::singleline(&mut form.title));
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
    let field = TextEdit::multiline(&mut form.brief).desired_rows(13);
    let hint = "What to do, what to leave alone, and how to tell that it's done. You can paste a \
        whole handoff.";
    let field = theme::field(field)
        .hint_text(hint)
        .min_size(vec2(0.0, 300.0));
    ScrollArea::vertical().max_height(330.0).show(ui, |ui| {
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
