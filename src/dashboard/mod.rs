//! The window for people: what runs, what waits and why, and the approval of new runs.
//!
//! It holds no decisions of its own, but it writes the first settings and new projects. Closing it changes nothing for the scheduler.

mod backend;
mod detail;
mod plan;
mod setup;
mod theme;

pub use backend::{Backend, Command, Connection, Programs};

use crate::clock::{Clock, local};
use crate::config::Home;
use crate::engine;
use crate::ipc::Request;
use crate::model::{Attempt, Phase, Run, RunControl, State, Task, TaskStatus};
use crate::report;
use crate::update::Version;
use backend::{AttemptFiles, Update, UpdateStage, Watched};
use egui::{Align, Button, Color32, Label, Layout, Panel, RichText, ScrollArea, Sense, Ui};
use egui_extras::{Column, TableBuilder};
use jiff::Timestamp;
use setup::{ProjectDialog, SetupPage};
use std::time::Duration;

/// The page that is shown for the selected run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    /// The table of tasks.
    Tasks,
    /// The morning report.
    Report,
}

/// A message at the bottom of the window.
#[derive(Debug)]
struct Notice {
    /// What to say.
    text: String,
    /// Whether something failed.
    failed: bool,
}

/// The dashboard window.
#[derive(Debug)]
pub struct Dashboard {
    /// The thread that waits for everything slow.
    backend: Backend,
    /// The source of the current time.
    clock: Clock,
    /// The latest saved state.
    state: State,
    /// Whether the scheduler is running.
    connection: Connection,
    /// How far an update is.
    stage: UpdateStage,
    /// The files of the selected attempt.
    files: AttemptFiles,
    /// Only runs of this project are listed, if set.
    project: Option<String>,
    /// The selected run.
    run: Option<String>,
    /// The selected task of that run.
    task: Option<String>,
    /// The selected attempt number. `None` follows the latest one.
    attempt: Option<u32>,
    /// The attempt that the backend watches.
    watched: Option<Watched>,
    /// The page of the selected run.
    page: Page,
    /// The run and the plan digest in the approval dialog, while it is open.
    approving: Option<(String, String)>,
    /// Whether there are no settings yet.
    needs_setup: bool,
    /// The page of the first start.
    setup: SetupPage,
    /// The dialog that adds a project, while it is open.
    adding: Option<ProjectDialog>,
    /// The latest message.
    notice: Option<Notice>,
}

impl Dashboard {
    /// Creates the dashboard of `home` inside `context`.
    pub fn new(context: &egui::Context, home: Home, programs: Programs, clock: Clock) -> Self {
        theme::install(context);
        let waker = context.clone();
        Self {
            backend: Backend::start(home, programs, move || waker.request_repaint()),
            clock,
            state: State::default(),
            connection: Connection::Unknown,
            stage: UpdateStage::default(),
            files: AttemptFiles::default(),
            project: None,
            run: None,
            task: None,
            attempt: None,
            watched: None,
            page: Page::Tasks,
            approving: None,
            needs_setup: false,
            setup: SetupPage::default(),
            adding: None,
            notice: None,
        }
    }

    /// Asks the backend to do something.
    fn command(&mut self, command: Command) {
        if self.backend.commands.send(command).is_err() {
            self.notice = Some(Notice {
                text: "The background thread ended. Restart the dashboard.".to_owned(),
                failed: true,
            });
        }
    }

    /// Takes in everything that the backend found out.
    fn receive(&mut self) {
        while let Ok(update) = self.backend.updates.try_recv() {
            match update {
                Update::State(state) => self.state = *state,
                Update::Connection(connection) => self.connection = connection,
                Update::Stage(stage) => self.stage = stage,
                Update::NeedsSetup(needed) => self.needs_setup = needed,
                Update::Agents(agents) => self.setup.receive(agents),
                Update::Files(files) => self.files = files,
                Update::Success(text) => {
                    self.notice = Some(Notice {
                        text,
                        failed: false,
                    })
                }
                Update::Failure(text) => self.notice = Some(Notice { text, failed: true }),
            }
        }
        let first = || self.listed_runs().first().map(|run| run.id.clone());
        if self.run.is_none() {
            self.run = first();
        }
    }

    /// Returns the runs of the selected project, those that need approval first, then the newest.
    fn listed_runs(&self) -> Vec<&Run> {
        let wanted = |run: &&Run| {
            self.project
                .as_ref()
                .is_none_or(|project| run.project == *project)
        };
        let mut runs: Vec<&Run> = self.state.runs.values().filter(wanted).collect();
        runs.sort_by_key(|run| {
            (
                run.approved_at.is_some(),
                std::cmp::Reverse(run.submitted_at),
            )
        });
        runs
    }

    /// Returns the attempts of a task, oldest first.
    fn attempts(&self, run: &str, task: &str) -> Vec<&Attempt> {
        let own = |attempt: &&Attempt| attempt.run == run && attempt.task == task;
        let mut attempts: Vec<&Attempt> = self.state.attempts.values().filter(own).collect();
        attempts.sort_by_key(|attempt| attempt.number);
        attempts
    }

    /// Tells the backend which attempt is on the screen.
    fn watch_selection(&mut self) {
        let selected = self
            .run
            .as_ref()
            .zip(self.task.as_ref())
            .and_then(|(run, task)| {
                let attempts = self.attempts(run, task);
                let chosen = attempts
                    .iter()
                    .find(|attempt| Some(attempt.number) == self.attempt);
                let attempt = chosen.or(attempts.last())?.id();
                let project = self.state.runs.get(run)?.project.clone();
                Some(Watched { project, attempt })
            });
        if selected != self.watched {
            self.watched.clone_from(&selected);
            self.command(Command::Watch(selected));
        }
    }

    /// Selects a run, or another one if `id` is `None`.
    fn select_run(&mut self, id: Option<String>) {
        self.run = id;
        self.task = None;
        self.attempt = None;
        self.page = Page::Tasks;
    }

    /// Draws the whole window.
    pub fn show(&mut self, ui: &mut Ui) {
        self.receive();
        if matches!(self.stage, UpdateStage::Installed(_)) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let now = self.clock.now();
        Panel::top("status")
            .frame(theme::panel())
            .show(ui, |ui| self.show_status(ui, now));
        if let Some(notice) = &self.notice {
            let color = if notice.failed {
                theme::ERROR
            } else {
                theme::SUCCESS
            };
            let text = RichText::new(&notice.text).color(color);
            let close = |ui: &mut Ui| {
                ui.add(Label::new(text).wrap());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.button("Dismiss").clicked()
                })
                .inner
            };
            let bar = Panel::bottom("notice").frame(theme::panel());
            if bar.show(ui, |ui| ui.horizontal(close).inner).inner {
                self.notice = None;
            }
        }
        if self.needs_setup {
            egui::CentralPanel::default().show(ui, |ui| self.show_setup(ui));
            return;
        }
        let list = Panel::left("runs").default_size(250.0).min_size(180.0);
        list.frame(theme::panel()).show(ui, |ui| self.show_runs(ui));
        // The run is cloned, so that buttons can change the dashboard while it is drawn.
        let run = self
            .run
            .as_ref()
            .and_then(|id| self.state.runs.get(id))
            .cloned();
        if let Some(run) = &run
            && let Some(task) = self.task.as_ref().and_then(|id| run.task(id)).cloned()
            && self.page == Page::Tasks
        {
            let panel = Panel::right("detail").default_size(370.0).min_size(280.0);
            panel
                .frame(theme::panel())
                .show(ui, |ui| self.show_detail(ui, run, &task, now));
        }
        egui::CentralPanel::default().show(ui, |ui| match &run {
            Some(run) => self.show_run(ui, run, now),
            None => {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.heading("No runs yet");
                    ui.label(weak(
                        "Submit a handoff with 'ettin submit <file>'. It shows up here.",
                    ));
                });
            }
        });
        self.show_approval(ui.ctx());
        self.show_project_dialog(ui.ctx());
        self.watch_selection();
        // Elapsed times and waiting times change without any news.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }

    /// Draws the state of the scheduler and of every provider.
    fn show_status(&mut self, ui: &mut Ui, now: Timestamp) {
        ui.horizontal(|ui| {
            ui.heading("ettin");
            ui.label(weak(Version::own().to_string()));
            ui.add_space(8.0);
            let (color, text) = match self.connection {
                Connection::Unknown => (theme::WEAK, "Looking for the scheduler"),
                Connection::Off => (theme::WARNING, "Scheduler is off"),
                Connection::Running => (theme::SUCCESS, "Scheduler is running"),
                Connection::Draining => (theme::WARNING, "Scheduler ends after the current work"),
            };
            dot(ui, color);
            ui.label(text);
            if let Some(wake) = engine::next_wake(&self.state, now) {
                ui.label(weak(format!("Next wake {}", local(wake))));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| match self.connection {
                Connection::Off if self.needs_setup => {}
                Connection::Off => {
                    if primary(ui, "Start scheduler").clicked() {
                        self.command(Command::StartScheduler);
                    }
                }
                Connection::Running => {
                    let hint = "Finishes what is running, starts nothing new, then ends the scheduler.";
                    if ui.button("Stop after current work").on_hover_text(hint).clicked() {
                        self.command(Command::Send(Request::Drain));
                    }
                }
                Connection::Unknown | Connection::Draining => {}
            });
        });
        if self.stage != UpdateStage::Unavailable {
            ui.horizontal(|ui| self.show_update(ui));
        }
        let mut names: Vec<String> = self.state.providers.keys().cloned().collect();
        let tasks = self.state.runs.values().flat_map(|run| &run.tasks);
        names.extend(tasks.map(|task| task.spec.provider.clone()));
        names.sort();
        names.dedup();
        ui.horizontal_wrapped(|ui| {
            for name in names {
                self.show_provider(ui, &name, now);
            }
        });
    }

    /// Draws how far an update is and the button that looks for one.
    fn show_update(&mut self, ui: &mut Ui) {
        let (idle, text) = match &self.stage {
            UpdateStage::Unavailable => return,
            UpdateStage::Checking => (false, weak("Looking for a new version")),
            UpdateStage::Latest => (true, weak("This is the latest version")),
            UpdateStage::Waiting(version) => (
                false,
                weak(format!(
                    "Version {version} is ready and gets installed once no agent is running"
                )),
            ),
            UpdateStage::Installing(version) => (false, weak(format!("Installing {version}"))),
            UpdateStage::Installed(version) => {
                (false, weak(format!("Version {version} is installed")))
            }
            UpdateStage::Failed(reason) => (
                true,
                RichText::new(format!("No update: {reason}")).color(theme::WARNING),
            ),
        };
        let button = ui.add_enabled(idle, Button::new("Check for updates").small());
        if button.clicked() {
            self.command(Command::CheckForUpdate);
        }
        ui.add(Label::new(text).truncate());
    }

    /// Draws what the provider called `name` is doing.
    fn show_provider(&mut self, ui: &mut Ui, name: &str, now: Timestamp) {
        let known = self.state.providers.get(name).cloned().unwrap_or_default();
        let busy = self
            .state
            .open_attempts()
            .find(|attempt| attempt.provider == name);
        let paused = known.paused_until.filter(|until| *until > now);
        let (color, text) = match (&known.halted, paused, busy) {
            (Some(reason), ..) => (theme::ERROR, format!("needs attention: {reason}")),
            (_, Some(until), _) => (
                theme::WARNING,
                format!("at its usage limit until {}", local(until)),
            ),
            (_, _, Some(attempt)) => (theme::ACCENT, format!("working on {}", attempt.id())),
            _ => (theme::SUCCESS, "ready".to_owned()),
        };
        dot(ui, color);
        ui.label(name);
        ui.label(weak(text));
        if known.halted.is_some() || paused.is_some() {
            let hint = "Use it again now. After a sign-in problem, sign in first.";
            let button = ui
                .small_button(format!("Resume {name}"))
                .on_hover_text(hint);
            if button.clicked() {
                let provider = name.to_owned();
                self.command(Command::Send(Request::ResumeProvider { provider }));
            }
        }
        ui.add_space(12.0);
    }

    /// Draws the list of runs with the project filter.
    fn show_runs(&mut self, ui: &mut Ui) {
        let mut projects: Vec<String> = self
            .state
            .runs
            .values()
            .map(|run| run.project.clone())
            .collect();
        projects.sort();
        projects.dedup();
        let before = self.project.clone();
        let title = before.clone().unwrap_or_else(|| "All projects".to_owned());
        let label = ui.label(weak("Project").small());
        let filter = egui::ComboBox::from_id_salt("project")
            .selected_text(title)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.project, None, "All projects");
                for project in projects {
                    ui.selectable_value(&mut self.project, Some(project.clone()), project);
                }
            });
        filter.response.labelled_by(label.id);
        let runs: Vec<Run> = self.listed_runs().into_iter().cloned().collect();
        if self.project != before && !runs.iter().any(|run| Some(&run.id) == self.run.as_ref()) {
            self.select_run(runs.first().map(|run| run.id.clone()));
        }
        ui.horizontal(|ui| {
            if ui.small_button("Add project").clicked() {
                self.adding = Some(ProjectDialog::default());
            }
            let hint = "Settings, projects and all files of the runs.";
            if ui.small_button("Open folder").on_hover_text(hint).clicked() {
                self.command(Command::OpenFolder);
            }
        });
        ui.add_space(4.0);
        ScrollArea::vertical().show(ui, |ui| {
            for run in &runs {
                let selected = self.run.as_ref() == Some(&run.id);
                let done = run
                    .tasks
                    .iter()
                    .filter(|task| task.status == TaskStatus::Done)
                    .count();
                let (color, word) = run_stage(run);
                let mut card = theme::card();
                if selected {
                    card = card.fill(theme::SELECTED);
                }
                let response = card.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(Label::new(&run.title).truncate());
                    ui.label(weak(&run.id).small());
                    ui.horizontal(|ui| {
                        dot(ui, color);
                        ui.label(
                            weak(format!("{word}, {done} of {} done", run.tasks.len())).small(),
                        );
                    });
                });
                if response.response.interact(Sense::click()).clicked() {
                    self.select_run(Some(run.id.clone()));
                }
            }
        });
    }

    /// Draws the selected run.
    fn show_run(&mut self, ui: &mut Ui, run: &Run, now: Timestamp) {
        ui.add(Label::new(RichText::new(&run.title).heading()).wrap());
        let approved = match (run.approved_at, run.deadline()) {
            (None, _) => "not approved".to_owned(),
            (Some(at), None) => format!("approved {}", local(at)),
            (Some(at), Some(end)) => {
                format!("approved {}, starts work until {}", local(at), local(end))
            }
        };
        let about = format!(
            "{} in {}, submitted by {}, {approved}",
            run.id, run.project, run.submitted_by
        );
        ui.add(Label::new(weak(about)).wrap());
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| self.show_run_buttons(ui, run, now));
        ui.separator();
        match self.page {
            Page::Tasks => self.show_tasks(ui, run, now),
            Page::Report => {
                let text = report::render(&self.state, run, now);
                if ui.button("Copy report").clicked() {
                    ui.ctx().copy_text(text.clone());
                }
                ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| detail::markdown(ui, &text));
            }
        }
    }

    /// Draws the page choice and the actions of `run`.
    fn show_run_buttons(&mut self, ui: &mut Ui, run: &Run, now: Timestamp) {
        ui.selectable_value(&mut self.page, Page::Tasks, "Tasks");
        ui.selectable_value(&mut self.page, Page::Report, "Report");
        ui.add_space(16.0);
        let online = self.connection == Connection::Running;
        let closed = run.deadline().is_some_and(|deadline| now >= deadline);
        let id = run.id.clone();
        ui.add_enabled_ui(online, |ui| {
            let approval = match (run.approved_at, closed) {
                (None, _) => Some("Review and approve"),
                (Some(_), true) => Some("Open a new time window"),
                (Some(_), false) => None,
            };
            if let Some(text) = approval
                && primary(ui, text).clicked()
            {
                self.approving = Some((id.clone(), run.digest.clone()));
            }
            if run.approved_at.is_some() {
                let (text, request) = match run.control {
                    RunControl::Active => ("Pause", Request::Pause { run: id }),
                    RunControl::Paused => ("Resume", Request::Resume { run: id }),
                };
                let hint = "Pausing lets current work finish and starts nothing new in this run.";
                if ui.button(text).on_hover_text(hint).clicked() {
                    self.command(Command::Send(request));
                }
            }
        });
        if !online {
            ui.label(weak("Start the scheduler to make changes."));
        }
    }

    /// Draws the table of tasks.
    fn show_tasks(&mut self, ui: &mut Ui, run: &Run, now: Timestamp) {
        let mut clicked = None;
        let table = TableBuilder::new(ui)
            .striped(false)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(
                Column::initial(80.0)
                    .at_least(60.0)
                    .clip(true)
                    .resizable(true),
            )
            .column(Column::exact(74.0))
            .column(Column::exact(56.0))
            .column(
                Column::initial(60.0)
                    .at_least(40.0)
                    .clip(true)
                    .resizable(true),
            )
            .column(Column::exact(34.0))
            .column(Column::exact(70.0))
            .column(Column::remainder().at_least(120.0).clip(true));
        let table = table.header(24.0, |mut header| {
            for title in [
                "Task", "Status", "Provider", "After", "Tries", "Time", "Now",
            ] {
                header.col(|ui| {
                    ui.label(weak(title).small());
                });
            }
        });
        table.body(|mut body| {
            for task in &run.tasks {
                let id = &task.spec.id;
                body.row(30.0, |mut row| {
                    row.set_selected(self.task.as_ref() == Some(id));
                    row.col(|ui| {
                        ui.add(Label::new(id).truncate());
                    });
                    row.col(|ui| {
                        dot(ui, theme::status_color(task.status));
                        ui.label(task.status.to_string());
                    });
                    row.col(|ui| {
                        ui.label(&task.spec.provider);
                    });
                    row.col(|ui| {
                        ui.add(Label::new(weak(task.spec.depends_on.join(", "))).truncate());
                    });
                    row.col(|ui| {
                        ui.label(task.attempts.to_string());
                    });
                    row.col(|ui| {
                        let attempts = self.attempts(&run.id, id);
                        let time = attempts.last().map(|attempt| duration(attempt, now));
                        ui.label(time.unwrap_or_default());
                    });
                    row.col(|ui| {
                        let news = self.news(run, task, now);
                        ui.add(Label::new(&news).truncate()).on_hover_text(news);
                    });
                    if row.response().clicked() {
                        clicked = Some(id.clone());
                    }
                });
            }
        });
        if clicked.is_some() {
            // Clicking the selected task again closes its details.
            self.task = if self.task == clicked { None } else { clicked };
            self.attempt = None;
        }
    }

    /// Returns why a pending task waits, or the latest outcome of any other task.
    fn news(&self, run: &Run, task: &Task, now: Timestamp) -> String {
        let waiting = (task.status == TaskStatus::Pending)
            .then(|| engine::waiting_reason(&self.state, run, task, now))
            .flatten();
        match waiting {
            Some(wait) => wait.to_string(),
            None => task.outcome.clone(),
        }
    }
}

impl eframe::App for Dashboard {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

/// Returns secondary text.
fn weak(text: impl Into<String>) -> RichText {
    RichText::new(text).color(theme::WEAK)
}

/// Draws the colored dot in front of a status word.
fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 14.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

/// Draws the button of the main action.
fn primary(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(Button::new(RichText::new(text).color(theme::ON_ACCENT)).fill(theme::ACCENT))
}

/// Returns the color and the word for where `run` stands.
fn run_stage(run: &Run) -> (Color32, &'static str) {
    let any = |status| run.tasks.iter().any(|task| task.status == status);
    if run.approved_at.is_none() {
        (theme::WARNING, "Needs approval")
    } else if run.control == RunControl::Paused {
        (theme::WARNING, "Paused")
    } else if any(TaskStatus::Active) {
        (theme::ACCENT, "Working")
    } else if any(TaskStatus::Partial) || any(TaskStatus::Blocked) {
        (theme::ERROR, "Needs attention")
    } else if any(TaskStatus::Pending) {
        (theme::WEAK, "Waiting")
    } else {
        (theme::SUCCESS, "Finished")
    }
}

/// Returns how long `attempt` took, or has taken until `now`.
fn duration(attempt: &Attempt, now: Timestamp) -> String {
    let end = match attempt.phase {
        Phase::Finished { at, .. } => at,
        Phase::Reserved | Phase::Running { .. } => now,
    };
    let seconds = end.duration_since(attempt.reserved_at).as_secs().max(0);
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        _ => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
    }
}
