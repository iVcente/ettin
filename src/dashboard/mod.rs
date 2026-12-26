//! The window for people: what runs, what waits and why, and the approval of new handoffs.
//!
//! Everything belongs to one project. Its page is yellow when it needs a person and violet when it
//! goes on by itself. The window holds no decisions of its own, but it writes the first settings and new
//! projects. Closing it changes nothing for the scheduler.

mod art;
mod backend;
mod detail;
mod form;
mod guide;
mod markdown;
mod mentions;
mod needs;
mod options;
mod plan;
mod project;
mod settings;
mod setup;
mod theme;
mod timeline;
mod times;

pub use backend::{Backend, Command, Connection, Programs};

use crate::adapter::Model;
use crate::clock::Clock;
use crate::config::{Home, Limits};
use crate::engine::{self, Wait};
use crate::ipc::Request;
use crate::model::{Attempt, ModelChoice, Phase, Run, RunControl, State, Task, TaskStatus};
use art::{Art, Mood};
use backend::{AttemptFiles, Options, Update, UpdateStage, Watched};
use egui::{Id, Modal, Panel, Popup, Response, ScrollArea, Sense, Ui, ViewportCommand, vec2};
use form::Form;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use mentions::quoted;
use setup::{ProjectDialog, SetupPage};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use theme::Tone;
use timeline::{Reveal, Scroll};
use times::TimeDialog;

/// How long a message about something that worked stays.
const NOTICE_TIME: Duration = Duration::from_secs(6);

/// How long a message takes to appear and to go away.
const FADE_TIME: Duration = Duration::from_millis(200);

/// The width of the side bar.
const SIDE: f32 = 224.0;

/// What the window shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Page {
    /// The selected project.
    Project,
    /// The form for a new handoff.
    Form,
    /// What ettin is and how to try it.
    Guide,
    /// The settings.
    Settings,
    /// The settings of the selected project.
    Options,
}

/// How a project is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    /// What needs a person, one thing at a time.
    Needs,
    /// The queue of every agent, with everything about the selected handoff below.
    Timeline,
}

/// What the panel of a handoff shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    /// Everything about it.
    Details,
    /// The form that changes it.
    Change,
}

/// A message that floats over the page.
#[derive(Debug)]
struct Notice {
    /// What to say.
    text: String,
    /// Whether something failed.
    failed: bool,
    /// When it appeared.
    since: Instant,
}

impl Notice {
    /// Creates a message that appears now.
    fn new(text: impl Into<String>, failed: bool) -> Self {
        Self {
            text: text.into(),
            failed,
            since: Instant::now(),
        }
    }
}

/// What the icon next to the clock, or a second start of the program, asks the window to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowCall {
    /// Come to the front.
    Show,
    /// End the program. The scheduler goes on.
    Quit,
    /// End all agents, the scheduler and the program.
    StopAndQuit,
}

/// What a person wants to do with a project in the side bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProjectAction {
    /// Look at it.
    Open,
    /// Start or stop it.
    Switch,
    /// Look at its settings.
    Settings,
    /// Remove it.
    Remove,
}

/// Lets other threads call the window, even while it is hidden.
#[derive(Debug, Clone)]
pub struct Caller {
    /// Where the calls go.
    calls: Sender<WindowCall>,
    /// Wakes the window.
    context: egui::Context,
}

impl Caller {
    /// Passes `call` to the window.
    pub fn call(&self, call: WindowCall) {
        // If the window is gone, there is nothing left to do.
        let _ = self.calls.send(call);
        self.context.request_repaint();
    }
}

/// The dashboard window.
#[derive(Debug)]
pub struct Dashboard {
    /// The thread that waits for everything slow.
    backend: Backend,
    /// The source of the current time.
    clock: Clock,
    /// The pictures of the giant.
    art: Art,
    /// The latest saved state, with the changes that a person just made.
    state: State,
    /// The latest saved state while there are such changes.
    saved: State,
    /// The changes without an answer. The window shows them at once, so that nothing jumps back.
    changes: VecDeque<Vec<Request>>,
    /// Whether the scheduler is running.
    connection: Connection,
    /// How far an update is.
    stage: UpdateStage,
    /// The files of the selected attempt.
    files: AttemptFiles,
    /// What is on the screen.
    page: Page,
    /// The selected project.
    project: Option<String>,
    /// How it is shown. `None` picks what fits, so that new questions appear by themselves.
    view: Option<View>,
    /// Which of the things that need a person is shown.
    need: usize,
    /// The models that a person chose before the approval, by run and task.
    choices: BTreeMap<String, BTreeMap<String, ModelChoice>>,
    /// The run whose plan is open before the approval.
    reading: Option<String>,
    /// The selected task on the page of a run.
    task: Option<String>,
    /// The selected attempt number. `None` follows the latest one.
    attempt: Option<u32>,
    /// Whether everything that an agent did is shown, and not only the end.
    all_steps: bool,
    /// The attempt that the backend watches.
    watched: Option<Watched>,
    /// The run whose panel is open below the timeline.
    selected: Option<String>,
    /// Whether that panel was opened just now and should come into view.
    unfolded: bool,
    /// How long the page of the timeline was at most since a panel opened.
    reach: f32,
    /// How many rows each lane of the timeline had at most since a panel opened.
    rows: Vec<usize>,
    /// What that panel shows.
    tab: Tab,
    /// The run whose details are on the screen right now.
    shown: Option<String>,
    /// The part of the timeline that is in view.
    scroll: Scroll,
    /// What the timeline has to bring into view.
    reveal: Option<Reveal>,
    /// The times that a person added to the timeline of each project.
    times: BTreeMap<String, BTreeSet<Timestamp>>,
    /// The dialog about such a time, while it is open.
    timing: Option<TimeDialog>,
    /// What a person writes to the agent before a retry, by run and task.
    answers: BTreeMap<(String, String), String>,
    /// The form for a new handoff, while it is open.
    form: Option<Form>,
    /// The forms that change handoffs, by run. They stay until they are saved.
    drafts: BTreeMap<String, Form>,
    /// The run that is about to be cancelled, while the dialog asks about it.
    cancelling: Option<String>,
    /// The project that is about to be removed, while the dialog asks about it.
    removing: Option<String>,
    /// The name of a new group while a person types it.
    new_group: String,
    /// The groups whose projects are hidden in the side bar.
    folded: BTreeSet<String>,
    /// Whether there are no settings yet.
    needs_setup: bool,
    /// The page of the first start.
    setup: SetupPage,
    /// The dialog that adds a project, while it is open.
    adding: Option<ProjectDialog>,
    /// What the settings show.
    options: Options,
    /// The models of each provider, as far as they are known.
    models: BTreeMap<String, Vec<Model>>,
    /// The way for others to call the window.
    caller: Caller,
    /// Where these calls arrive.
    calls: Receiver<WindowCall>,
    /// Whether the window is only an icon next to the clock.
    hidden: bool,
    /// Whether the program is ending, whatever the settings say about closing.
    quitting: bool,
    /// The latest message.
    notice: Option<Notice>,
}

impl Dashboard {
    /// Creates the dashboard of `home` inside `context`.
    pub fn new(context: &egui::Context, home: Home, programs: Programs, clock: Clock) -> Self {
        theme::install(context);
        let waker = context.clone();
        let (sender, calls) = mpsc::channel();
        let caller = Caller {
            calls: sender,
            context: context.clone(),
        };
        Self {
            backend: Backend::start(home, programs, move || waker.request_repaint()),
            clock,
            art: Art::new(),
            state: State::default(),
            saved: State::default(),
            changes: VecDeque::new(),
            connection: Connection::Unknown,
            stage: UpdateStage::default(),
            files: AttemptFiles::default(),
            page: Page::Project,
            project: None,
            view: None,
            need: 0,
            choices: BTreeMap::new(),
            reading: None,
            task: None,
            attempt: None,
            all_steps: false,
            watched: None,
            selected: None,
            unfolded: false,
            reach: 0.0,
            rows: Vec::new(),
            tab: Tab::Details,
            shown: None,
            scroll: Scroll::default(),
            reveal: None,
            times: BTreeMap::new(),
            timing: None,
            answers: BTreeMap::new(),
            form: None,
            drafts: BTreeMap::new(),
            cancelling: None,
            removing: None,
            new_group: String::new(),
            folded: BTreeSet::new(),
            needs_setup: false,
            setup: SetupPage::default(),
            adding: None,
            options: Options::default(),
            models: BTreeMap::new(),
            caller,
            calls,
            hidden: false,
            quitting: false,
            notice: None,
        }
    }

    /// Returns the way for other threads to call the window.
    pub fn caller(&self) -> Caller {
        self.caller.clone()
    }

    /// Returns the state that the window shows, which can be a moment behind the saved one.
    pub fn shown_state(&self) -> &State {
        &self.state
    }

    /// Returns whether there should be an icon next to the clock.
    pub fn wants_tray(&self) -> bool {
        self.options.preferences.keep_in_tray || self.hidden
    }

    /// Hides the window, or remembers that it opened hidden.
    pub fn hide(&mut self, context: &egui::Context) {
        self.hidden = true;
        self.command(Command::Hidden(true));
        context.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    /// Does what has to happen even while the window is hidden.
    pub fn update(&mut self, context: &egui::Context) {
        self.receive();
        while let Ok(call) = self.calls.try_recv() {
            match call {
                WindowCall::Quit => self.quitting = true,
                // The window has to stay until the scheduler knows.
                WindowCall::StopAndQuit => self.command(Command::Shutdown),
                WindowCall::Show => {
                    self.hidden = false;
                    self.command(Command::Hidden(false));
                    context.send_viewport_cmd(ViewportCommand::Visible(true));
                    context.send_viewport_cmd(ViewportCommand::Minimized(false));
                    context.send_viewport_cmd(ViewportCommand::Focus);
                }
            }
        }
        // The new version has its own window by now.
        self.quitting |= matches!(self.stage, UpdateStage::Installed(_));
        let closing = context.input(|input| input.viewport().close_requested());
        if closing && !self.quitting && self.options.preferences.keep_in_tray {
            context.send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide(context);
        } else if self.quitting && !closing {
            context.send_viewport_cmd(ViewportCommand::Close);
            context.request_repaint();
        }
    }

    /// Asks the backend to do something.
    fn command(&mut self, command: Command) {
        if self.backend.commands.send(command).is_err() {
            let text = "The background thread ended. Restart ettin.";
            self.notice = Some(Notice::new(text, true));
        }
    }

    /// Asks the scheduler for several things that belong together, and shows them at once.
    fn change(&mut self, requests: Vec<Request>) {
        if self.changes.is_empty() {
            self.saved = self.state.clone();
        }
        self.changes.push_back(requests.clone());
        self.replay();
        self.command(Command::Change(requests));
    }

    /// Shows the saved state together with the changes without an answer.
    fn replay(&mut self) {
        self.state = self.saved.clone();
        let limits = Limits::default();
        for request in self.changes.iter().flatten() {
            // What the scheduler is going to refuse just doesn't show up.
            let _ = match request {
                Request::Arrange {
                    run,
                    provider,
                    place,
                } => {
                    let mut after = self.state.clone();
                    let moved = provider.as_ref().map_or(Ok(()), |name| {
                        engine::move_to(&mut after, run, name, &limits)
                    });
                    let placed =
                        moved.and_then(|()| engine::arrange(&mut after, run, place.clone()));
                    placed.map(|()| self.state = after)
                }
                Request::SetParallel { run, parallel } => {
                    engine::set_parallel(&mut self.state, run, *parallel)
                }
                _ => Ok(()),
            };
        }
    }

    /// Asks the scheduler to do something.
    fn send(&mut self, request: Request) {
        self.command(Command::Send(request));
    }

    /// Takes in everything that the backend found out.
    fn receive(&mut self) {
        while let Ok(update) = self.backend.updates.try_recv() {
            match update {
                Update::State(state) if self.changes.is_empty() => self.state = *state,
                Update::State(state) => {
                    self.saved = *state;
                    self.replay();
                }
                Update::Settled => {
                    self.changes.pop_front();
                    self.replay();
                }
                Update::Connection(connection) => self.connection = connection,
                Update::Stage(stage) => self.stage = stage,
                Update::NeedsSetup(needed) => self.needs_setup = needed,
                Update::Options(options) => self.options = options,
                Update::Models(models) => self.models = models,
                Update::Agents(agents) => self.setup.receive(agents),
                Update::Files(files) => self.files = files,
                Update::Success(text) => self.notice = Some(Notice::new(text, false)),
                Update::Ended => self.quitting = true,
                Update::Saved => self.close_form(),
                Update::Added(project, text) => {
                    // A person who went on to another page meanwhile stays there.
                    let waits = text.is_some() || matches!(self.page, Page::Form | Page::Guide);
                    if let Some(text) = text {
                        self.notice = Some(Notice::new(text, false));
                    }
                    self.close_form();
                    if waits && self.project.as_ref() != Some(&project) {
                        self.open_project(project);
                    }
                    if waits {
                        self.page = Page::Project;
                    }
                }
                Update::Failure(text) => {
                    for form in self.form.iter_mut().chain(self.drafts.values_mut()) {
                        form.saving = false;
                    }
                    self.notice = Some(Notice::new(text, true));
                }
            }
        }
        let projects = self.projects();
        if self
            .project
            .as_ref()
            .is_none_or(|own| !projects.contains(own))
        {
            // Something that needs a person is more useful than the first letter.
            let now = self.clock.now();
            let urgent = projects
                .iter()
                .find(|name| !self.needs(name, now).is_empty());
            self.project = urgent.or(projects.first()).cloned();
            if self.page == Page::Options {
                self.page = Page::Project;
            }
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| !notice.failed && notice.since.elapsed() > NOTICE_TIME)
        {
            self.notice = None;
        }
    }

    /// Closes the forms that were saved.
    fn close_form(&mut self) {
        if self.form.take_if(|form| form.saving).is_some() && self.page == Page::Form {
            self.page = Page::Project;
        }
        let selected = self.selected.as_ref();
        let saved = selected.and_then(|id| self.drafts.get(id));
        if saved.is_some_and(|form| form.saving) {
            self.tab = Tab::Details;
        }
        self.drafts.retain(|_, form| !form.saving);
    }

    /// Returns the names of all projects.
    fn projects(&self) -> Vec<String> {
        let mut projects = self.options.projects.clone();
        projects.extend(self.state.runs.values().map(|run| run.project.clone()));
        projects.sort();
        projects.dedup();
        projects
    }

    /// Returns the runs of `project` in the order of the queue. Those without approval are last.
    fn runs_of(&self, project: &str) -> Vec<&Run> {
        let runs = self.state.runs.values();
        let mut runs: Vec<&Run> = runs.filter(|run| run.project == project).collect();
        runs.sort_by_key(|run| {
            let place = run.place();
            (place.0.is_none(), place)
        });
        runs
    }

    /// Returns the title of the run called `id`.
    fn title_of(&self, id: &str) -> String {
        let run = self.state.runs.get(id);
        run.map_or_else(|| id.to_owned(), |run| run.title.clone())
    }

    /// Returns the attempts of a task, oldest first.
    fn attempts(&self, run: &str, task: &str) -> Vec<&Attempt> {
        let own = |attempt: &&Attempt| attempt.run == run && attempt.task == task;
        let mut attempts: Vec<&Attempt> = self.state.attempts.values().filter(own).collect();
        attempts.sort_by_key(|attempt| attempt.number);
        attempts
    }

    /// Returns a provider other than `name` that could take over its work.
    fn other_provider(&self, name: &str, now: Timestamp) -> Option<String> {
        let free = |other: &&String| {
            let known = self.state.providers.get(*other);
            *other != name
                && known.is_none_or(|known| {
                    known.halted.is_none() && known.paused_until.is_none_or(|until| until <= now)
                })
        };
        self.options.providers.iter().find(free).cloned()
    }

    /// Tells the backend which attempt is on the screen.
    fn watch_selection(&mut self) {
        let selected = match (&self.shown, &self.task) {
            (Some(run), Some(task)) => {
                let attempts = self.attempts(run, task);
                let chosen = attempts
                    .iter()
                    .find(|attempt| Some(attempt.number) == self.attempt);
                let project = self.state.runs.get(run).map(|run| run.project.clone());
                let attempt = chosen.or(attempts.last());
                project.zip(attempt).map(|(project, attempt)| Watched {
                    project,
                    attempt: attempt.id(),
                    provider: attempt.provider.clone(),
                })
            }
            _ => None,
        };
        if selected != self.watched {
            self.watched.clone_from(&selected);
            self.command(Command::Watch(selected));
        }
    }

    /// Shows `project` in the way that fits.
    fn open_project(&mut self, project: String) {
        self.project = Some(project);
        self.page = Page::Project;
        self.view = None;
        self.need = 0;
        self.selected = None;
        self.reading = None;
    }

    /// Opens the panel of the run called `id`.
    fn select(&mut self, id: &str) {
        let run = self.state.runs.get(id);
        self.task = run.and_then(current_task).map(|task| task.spec.id.clone());
        self.attempt = None;
        self.all_steps = false;
        self.tab = Tab::Details;
        self.selected = Some(id.to_owned());
        self.unfolded = true;
    }

    /// Shows the run called `id` on the timeline, with everything about it.
    fn open_handoff(&mut self, id: &str) {
        let Some(run) = self.state.runs.get(id) else {
            return;
        };
        // A link can lead to another project.
        self.project = Some(run.project.clone());
        self.page = Page::Project;
        self.view = Some(View::Timeline);
        self.reveal = Some(Reveal::Clip(id.to_owned()));
        self.select(id);
    }

    /// Draws the whole window.
    pub fn show(&mut self, ui: &mut Ui) {
        let now = self.clock.now();
        self.shown = None;
        if self.needs_setup {
            self.paper_page(ui, Tone::Loud, Self::show_setup);
            self.show_notice(ui.ctx());
            return;
        }
        Panel::left("projects")
            .exact_size(SIDE)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::INK)
                    .inner_margin(egui::Margin::symmetric(12, 22)),
            )
            .show(ui, |ui| self.show_side(ui, now));
        self.show_connection(ui);
        match self.page.clone() {
            Page::Project => self.show_project(ui, now),
            Page::Form => self.show_form(ui, now),
            Page::Guide => self.paper_page(ui, Tone::Quiet, Self::show_guide),
            Page::Settings => self.paper_page(ui, Tone::Quiet, Self::show_settings),
            Page::Options => match self.project.clone() {
                Some(project) => self.paper_page(ui, Tone::Quiet, |own, ui| {
                    own.show_options(ui, &project);
                }),
                None => self.page = Page::Project,
            },
        }
        self.show_cancelling(ui.ctx());
        self.show_removing(ui.ctx());
        self.show_project_dialog(ui.ctx());
        self.show_time_dialog(ui.ctx(), now);
        self.show_notice(ui.ctx());
        self.watch_selection();
        // Elapsed times and waiting times change without any news.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }

    /// Draws a page in `tone` that scrolls when it is too long.
    fn paper_page(&mut self, ui: &mut Ui, tone: Tone, contents: impl FnOnce(&mut Self, &mut Ui)) {
        theme::scroll_page(ui, tone, |ui| {
            ui.set_min_width(ui.available_width());
            contents(self, ui);
        });
    }

    /// Returns `text` with the names of handoffs instead of their IDs.
    fn with_titles(&self, text: &str) -> String {
        let runs = self.state.runs.values();
        runs.fold(text.to_owned(), |text, run| {
            let title = format!("andoff {}", quoted(&run.title));
            text.replace(&format!("andoff '{}'", run.id), &title)
        })
    }

    /// Draws the latest message. It floats over the page, so that nothing below it moves.
    fn show_notice(&mut self, context: &egui::Context) {
        let Some(notice) = &self.notice else {
            return;
        };
        let runs = self.state.runs.keys();
        let named = runs.filter(|id| notice.text.contains(&format!("andoff '{id}'")));
        let named: Vec<String> = named.cloned().collect();
        let text = self.with_titles(&notice.text);
        let age = notice.since.elapsed();
        let mut opacity = age.div_duration_f32(FADE_TIME).min(1.0);
        if !notice.failed {
            let left = NOTICE_TIME.saturating_sub(age);
            opacity = opacity.min(left.div_duration_f32(FADE_TIME));
        }
        if opacity < 1.0 {
            context.request_repaint();
        } else if !notice.failed {
            context.request_repaint_after(NOTICE_TIME.saturating_sub(age + FADE_TIME));
        }
        let fill = if notice.failed {
            theme::RED
        } else {
            theme::INK
        };
        let frame = egui::Frame::new()
            .fill(fill)
            .stroke(egui::Stroke::new(1.0, theme::PAPER.gamma_multiply(0.25)))
            .corner_radius(14)
            .inner_margin(egui::Margin {
                left: 18,
                right: 4,
                top: 4,
                bottom: 4,
            });
        let screen = context.content_rect();
        // The side bar has no room for it, so it stands in the middle of the page.
        let side = if self.needs_setup { 0.0 } else { SIDE };
        let most = (screen.width() - side - 140.0).min(640.0);
        let area = egui::Area::new(egui::Id::unique("notice"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(side / 2.0, -20.0));
        let shown = area.show(context, |ui| {
            ui.set_opacity(opacity);
            let bar = frame.show(ui, |ui| {
                Tone::Calm.apply(ui);
                ui.horizontal(|ui| {
                    let look = |piece: &str| theme::strong(piece, 15.0).color(theme::PAPER);
                    // The row gets its height first, so that everything stands in its middle.
                    ui.set_min_height(40.0);
                    let font = theme::strong_font(15.0);
                    let galley = ui.painter().layout(text.clone(), font, theme::PAPER, most);
                    ui.allocate_ui_with_layout(
                        galley.size() + egui::vec2(2.0, 0.0),
                        egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                        |ui| self.show_mentions(ui, &text, &named, look),
                    );
                    theme::icon(ui, theme::Icon::Cross, "Close").clicked()
                })
                .inner
            });
            bar.inner
        });
        if shown.inner {
            self.notice = None;
        } else if shown.response.contains_pointer()
            && age > FADE_TIME
            && let Some(notice) = &mut self.notice
        {
            // Nobody has to hurry while they read it.
            notice.since = Instant::now()
                .checked_sub(FADE_TIME)
                .unwrap_or(notice.since);
        }
    }

    /// Says when nothing can start, with the button that changes it.
    fn show_connection(&mut self, ui: &mut Ui) {
        let text = match self.connection {
            Connection::Unknown | Connection::Running => return,
            Connection::Off => "ettin is turned off, so no project can start anything.",
            Connection::Draining => "ettin turns off once the current work is done.",
        };
        let action = (self.connection == Connection::Off).then_some("Turn it on");
        if show_bar(ui, text, action) {
            self.command(Command::StartScheduler);
        }
    }

    /// Says that `project` is stopped, if it is.
    fn note_stopped(&self, ui: &mut Ui, project: &str) {
        if engine::is_stopped(&self.state, project) {
            theme::note(ui, "Stopped, so nothing new starts here.");
        }
    }

    /// Draws the bar with all projects.
    fn show_side(&mut self, ui: &mut Ui, now: Timestamp) {
        ui.visuals_mut().override_text_color = Some(theme::PAPER);
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            ui.label(theme::strong("ettin", 26.0));
        });
        ui.add_space(6.0);
        let mut place = None;
        let bottom = Panel::bottom("side").show_separator_line(false);
        bottom.frame(egui::Frame::NONE).show(ui, |ui| {
            // An update closes this window, so nobody should be surprised by it.
            let news = match &self.stage {
                UpdateStage::Waiting(version) => {
                    format!(
                        "Version {version} is ready. It gets installed once no agent is working."
                    )
                }
                UpdateStage::Installing(version) => format!("Installing version {version}"),
                UpdateStage::Installed(version) => format!("Version {version} is installed"),
                UpdateStage::Failed(_) => "The update didn't work. See the settings.".to_owned(),
                _ => String::new(),
            };
            if !news.is_empty() {
                ui.add(egui::Label::new(egui::RichText::new(news).size(14.0)).wrap());
                ui.add_space(6.0);
            }
            for (name, page) in [
                ("How ettin works", Page::Guide),
                ("Settings", Page::Settings),
            ] {
                let chosen = self.page == page;
                if side_button(ui, name, chosen) {
                    place = Some(page);
                }
            }
        });
        if let Some(page) = place {
            self.page = page;
        }
        ScrollArea::vertical().show(ui, |ui| {
            let mut projects = self.projects();
            // Those without a group come first.
            projects.sort_by_cached_key(|project| self.group_of(project));
            let mut group = None;
            for project in projects {
                let own = self.group_of(&project);
                if own != group {
                    group.clone_from(&own);
                    self.show_group(ui, own.as_deref().unwrap_or_default(), now);
                }
                if own.is_some_and(|own| self.folded.contains(&own)) {
                    continue;
                }
                let own = self.project.as_ref() == Some(&project);
                let chosen = own && !matches!(self.page, Page::Guide | Page::Settings);
                let (state, urgent) = self.summary(&project, now);
                // Without a scheduler nothing can be started or stopped.
                let online = self.is_online();
                let stopped = online.then(|| engine::is_stopped(&self.state, &project));
                match side_project(ui, &project, (&state, urgent), stopped, chosen) {
                    None => {}
                    Some(ProjectAction::Open) => self.open_project(project),
                    Some(ProjectAction::Switch) => {
                        let stopped = stopped == Some(false);
                        self.send(Request::SetStopped { project, stopped });
                    }
                    Some(ProjectAction::Settings) => {
                        self.open_project(project);
                        self.page = Page::Options;
                    }
                    Some(ProjectAction::Remove) => self.removing = Some(project),
                }
            }
            if side_button(ui, "+ Add a project", false) {
                self.adding = Some(ProjectDialog::default());
            }
        });
    }

    /// Draws the name of `group` in the side bar, which hides or shows its projects.
    fn show_group(&mut self, ui: &mut Ui, group: &str, now: Timestamp) {
        let folded = self.folded.contains(group);
        ui.add_space(8.0);
        let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 6));
        let shown = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (arrow, _) = ui.allocate_exact_size(egui::vec2(10.0, 18.0), Sense::hover());
                theme::arrow(ui, arrow.center(), !folded);
                let name = theme::strong(group, 14.5).color(theme::FAINT);
                ui.add(egui::Label::new(name).truncate());
                let mut projects = self.projects().into_iter();
                let waits = projects.any(|project| {
                    self.group_of(&project).as_deref() == Some(group)
                        && self.summary(&project, now).1
                });
                if folded && waits {
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 18.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 5.0, theme::YELLOW);
                }
            });
        });
        let name = format!("Group {group}");
        if theme::clickable(ui, &shown.response, &name, !folded, (8, theme::PAPER)).clicked() {
            if folded {
                self.folded.remove(group);
            } else {
                self.folded.insert(group.to_owned());
            }
        }
    }

    /// Returns in a few words how `project` is doing, and whether it needs a person.
    fn summary(&self, project: &str, now: Timestamp) -> (String, bool) {
        let known = self.state.projects.get(project);
        if known.is_some_and(|project| project.leaving) {
            return ("Being removed".to_owned(), false);
        }
        if let Some(need) = self.needs(project, now).first() {
            return (need.summary(), true);
        }
        let runs = self.runs_of(project);
        let count = |status| {
            let own = |run: &&&Run| {
                current_task(run).is_some_and(|task| task.status == status) && !run.is_over()
            };
            runs.iter().filter(own).count()
        };
        let text = match (count(TaskStatus::Active), count(TaskStatus::Pending)) {
            (0, 0) if engine::is_stopped(&self.state, project) => "Stopped".to_owned(),
            (0, 0) => "Nothing to do".to_owned(),
            (0, waiting) if engine::is_stopped(&self.state, project) => {
                format!("Stopped, {waiting} waiting")
            }
            (0, waiting) => format!("{waiting} waiting"),
            (working, _) => format!("{working} working"),
        };
        (text, false)
    }

    /// Asks once more before a run is cancelled, while that is open.
    fn show_cancelling(&mut self, context: &egui::Context) {
        let Some(id) = self.cancelling.clone() else {
            return;
        };
        let run = self.state.runs.get(&id);
        let started = run.is_some_and(Run::has_started);
        let title = self.title_of(&id);
        let mut decided = None;
        let dialog = Modal::new(Id::unique("cancelling")).frame(theme::dialog());
        let dialog = dialog.show(context, |ui| {
            Tone::Paper.apply(ui);
            ui.set_width(460.0);
            theme::title(ui, format!("Cancel \u{201c}{title}\u{201d}?"), 28.0);
            theme::note(
                ui,
                if started {
                    "The agent stops right away. Files that it already changed stay as they are."
                } else {
                    "It leaves the queue and never starts."
                },
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if theme::action(ui, "Cancel it for good").clicked() {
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
            self.cancelling = None;
            if confirmed {
                // What never started leaves the timeline, and the rest says what happened to it.
                if !started {
                    self.selected = None;
                }
                self.send(Request::Cancel { run: id });
            }
        }
    }

    /// Returns in a few words what `task` waits for.
    fn why(&self, run: &Run, task: &Task, now: Timestamp) -> String {
        let named = |id: &str| quoted(&self.title_of(id.split('/').next().unwrap_or(id)));
        match engine::waiting_reason(&self.state, run, task, now) {
            None => "Starts in a moment".to_owned(),
            Some(Wait::Approval) => "Waits for your OK".to_owned(),
            Some(Wait::Paused) if run.control == RunControl::Barrier => {
                "On hold, stops its row".to_owned()
            }
            Some(Wait::Paused) => "On hold, gets skipped".to_owned(),
            Some(Wait::Cancelled) => "Cancelled".to_owned(),
            Some(Wait::ProjectStopped(project)) => format!("When you start {project}"),
            Some(Wait::Run { run, .. }) => format!("After {}", named(&run)),
            Some(Wait::Beside(run)) => format!("With {}", named(&run)),
            Some(Wait::Behind(run)) => format!("After {}", named(&run)),
            Some(Wait::Start(at)) => moment(at, now),
            Some(Wait::WindowClosed) => "Its time is over".to_owned(),
            Some(Wait::Dependency { task, .. }) => format!("After its step \u{201c}{task}\u{201d}"),
            Some(Wait::Backoff(at)) => format!("Tries again: {}", moment(at, now)),
            Some(Wait::ProviderHalted { provider, .. }) => {
                format!("{} needs you", name_of(&provider))
            }
            Some(Wait::ProviderPaused { provider, until }) => {
                let name = name_of(&provider);
                format!("{name} is out of credit until {}", clock_time(until))
            }
            Some(Wait::ProviderBusy { provider, .. }) => {
                format!("When {} is free", name_of(&provider))
            }
            Some(Wait::Workspace { holder, .. } | Wait::Machine { holder }) => {
                format!("When {} is done", named(&holder))
            }
            Some(Wait::OutsideProgram(program)) => format!("When you close {program}"),
        }
    }
}

impl eframe::App for Dashboard {
    fn logic(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.update(context);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

/// Draws a bright bar at the top. Returns true if its `action` was clicked.
fn show_bar(ui: &mut Ui, text: &str, action: Option<&str>) -> bool {
    let frame = egui::Frame::new()
        .fill(theme::CARD)
        .inner_margin(egui::Margin::symmetric(44, 12));
    let bar = Panel::top("connection")
        .show_separator_line(false)
        .frame(frame);
    let shown = bar.show(ui, |ui| {
        Tone::Paper.apply(ui);
        ui.horizontal(|ui| {
            // The row gets its height first, so that the text stands in its middle.
            ui.set_min_height(50.0);
            ui.label(theme::strong(text, 18.0));
            action.is_some_and(|action| theme::action(ui, action).clicked())
        })
        .inner
    });
    shown.inner
}

/// Shows the menu of the project in `row` after a right-click. Returns what was chosen.
fn project_menu(row: &Response, stopped: Option<bool>) -> Option<ProjectAction> {
    let menu = Popup::context_menu(row).frame(theme::card().inner_margin(6).corner_radius(10));
    let shown = menu.show(|ui| {
        Tone::Paper.apply(ui);
        ui.spacing_mut().item_spacing.y = 2.0;
        let mut action = None;
        if let Some(stopped) = stopped {
            let word = if stopped { "Start" } else { "Stop" };
            if theme::entry(ui, &format!("{word} the project")) {
                action = Some(ProjectAction::Switch);
            }
        }
        if theme::entry(ui, "Project settings") {
            action = Some(ProjectAction::Settings);
        }
        if stopped.is_some() && theme::entry(ui, "Remove it from ettin") {
            action = Some(ProjectAction::Remove);
        }
        action
    });
    shown.and_then(|shown| shown.inner)
}

/// Draws a line of the side bar and returns true if it was clicked.
fn side_button(ui: &mut Ui, name: &str, chosen: bool) -> bool {
    let (fill, color) = side_colors(chosen);
    let frame = egui::Frame::new()
        .fill(fill)
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(14, 10));
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(theme::strong(name, 16.0).color(color));
    });
    theme::clickable(ui, &shown.response, name, chosen, (10, color)).clicked()
}

/// Returns the fill and the text color of an entry in the side bar.
fn side_colors(chosen: bool) -> (egui::Color32, egui::Color32) {
    if chosen {
        (theme::CARD, theme::INK)
    } else {
        (theme::INK, theme::PAPER)
    }
}

/// Draws a project in the side bar with its `state`, which may be urgent, and the button that starts
/// or stops it. Returns what a person wants to do with it.
fn side_project(
    ui: &mut Ui,
    name: &str,
    (state, urgent): (&str, bool),
    stopped: Option<bool>,
    chosen: bool,
) -> Option<ProjectAction> {
    let (fill, color) = side_colors(chosen);
    let frame = egui::Frame::new()
        .fill(fill)
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(14, 12));
    let shown = frame.show(ui, |ui| {
        let width = ui.available_width();
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.scope(|ui| {
            // The button has its own place on the right.
            ui.set_max_width(width - 36.0);
            ui.add(egui::Label::new(theme::strong(name, 19.0).color(color)).truncate());
            if urgent {
                theme::chip(ui, state, theme::YELLOW, theme::INK);
            } else {
                let color = if chosen { theme::GRAY } else { theme::FAINT };
                ui.add(egui::Label::new(theme::strong(state, 14.5).color(color)).truncate());
            }
        });
    });
    let row = theme::clickable(ui, &shown.response, name, chosen, (10, color));
    let mut action = project_menu(&row, stopped);
    if let Some(stopped) = stopped {
        let (word, hint) = if stopped {
            ("Start", "Lets its handoffs start.")
        } else {
            ("Stop", "Finishes what is running and starts nothing new.")
        };
        let name = format!("{word} {name}");
        let center = row.rect.right_center() - vec2(27.0, 0.0);
        let button = theme::switch_button(ui, center, &name, stopped, color);
        if button.on_hover_text(format!("{name}. {hint}")).clicked() {
            action = Some(ProjectAction::Switch);
        }
    }
    action.or(row.clicked().then_some(ProjectAction::Open))
}

/// Returns the name of `provider` for people.
fn name_of(provider: &str) -> String {
    match provider {
        "claude" => "Claude".to_owned(),
        "codex" => "Codex".to_owned(),
        other => other.to_owned(),
    }
}

/// Returns an ID such as `files-changed` as words for people.
fn sentence(id: &str) -> String {
    let words = id.replace(['-', '_'], " ");
    let mut letters = words.chars();
    let first = letters.next().map(char::to_uppercase);
    first.into_iter().flatten().chain(letters).collect()
}

/// Returns the task of `run` that matters now: the active one, or the first that isn't done.
fn current_task(run: &Run) -> Option<&Task> {
    let mut open = run.tasks.iter();
    let active = open.find(|task| task.status == TaskStatus::Active);
    let mut rest = run.tasks.iter();
    active
        .or_else(|| rest.find(|task| task.status != TaskStatus::Done))
        .or(run.tasks.last())
}

/// Returns the local time of day.
fn clock_time(at: Timestamp) -> String {
    let at = TimeZone::system().to_datetime(at);
    format!("{:02}:{:02}", at.hour(), at.minute())
}

/// Returns the local day and time, such as `Tomorrow at 08:00`.
fn moment(at: Timestamp, now: Timestamp) -> String {
    let zone = TimeZone::system();
    let (day, today) = (zone.to_datetime(at).date(), zone.to_datetime(now).date());
    let time = clock_time(at);
    if day == today {
        format!("Today at {time}")
    } else if today.tomorrow().is_ok_and(|tomorrow| day == tomorrow) {
        format!("Tomorrow at {time}")
    } else {
        format!("{} at {time}", day.strftime("%a %-d %b"))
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
