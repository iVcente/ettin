//! The panel about one run: its steps, every attempt and what proves the work, or a way to change it.

use super::mentions::quoted;
use super::project::{color_of, tone_of};
use super::{
    Dashboard, Mood, Tab, current_task, duration, markdown, moment, name_of, plan, sentence, theme,
};
use crate::adapter::Step;
use crate::engine::{self, Arrangement, Wait};
use crate::ipc::Request;
use crate::model::{Attempt, Phase, Run, RunControl, Severity, Task, TaskStatus, WorkerResult};
use crate::report;
use egui::{Color32, Label, RichText, Sense, Ui, vec2};
use jiff::Timestamp;
use std::collections::BTreeSet;
use theme::{Icon, Tone};

/// How many steps of an agent are shown at first.
const RECENT: usize = 8;

/// How many lines are shown of something that came back to an agent.
const SHORT: usize = 15;

/// How many lines are shown of the messages of its program.
const LONG: usize = 60;

/// The room for the word in front of an entry.
const WORDS: f32 = 84.0;

/// From which width on the work and its plan stand next to each other.
const WIDE: f32 = 900.0;

impl Dashboard {
    /// Draws the panel of `run` below the timeline.
    pub(super) fn show_panel(&mut self, ui: &mut Ui, run: &Run, now: Timestamp) {
        if std::mem::take(&mut self.unfolded) {
            // Its beginning is enough, so that the clip stays in view if there is room for both.
            let start =
                egui::Rect::from_min_size(ui.next_widget_position(), egui::vec2(1.0, 240.0));
            ui.scroll_to_rect(start, None);
        }
        let changeable = !run.has_started() && !run.is_over();
        if !changeable {
            self.tab = Tab::Details;
            self.drafts.remove(&run.id);
        }
        ui.horizontal(|ui| {
            ui.set_min_height(50.0);
            theme::from_right(ui, |ui| {
                if changeable {
                    let tabs = [("Change", Tab::Change), ("Details", Tab::Details)];
                    self.tab = theme::tabs(ui, tabs, self.tab);
                }
                if run.tasks.len() > 1 && self.tab == Tab::Details {
                    // They are about all steps, so they can't stand in one of them.
                    self.show_actions(ui, run, now);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let title = theme::strong(&run.title, 32.0);
                    ui.add(Label::new(title).truncate());
                });
            });
        });
        ui.add_space(6.0);
        if self.tab == Tab::Change {
            self.show_change(ui, run, now);
            return;
        }
        self.shown = Some(run.id.clone());
        let how = match (run.approved_at, run.automatic) {
            (None, _) => "It waits for your OK.".to_owned(),
            (Some(at), true) => format!("Started without asking: {}.", moment(at, now)),
            (Some(at), false) => format!("You said yes: {}.", moment(at, now)),
        };
        let mut about = format!("Added by {}. {how}", run.submitted_by);
        if !run.is_over() {
            if run.parallel && run.row.is_none() {
                about += " It runs at the same time as others.";
            }
            about += match run.control {
                RunControl::Barrier => " It is on hold, and nothing behind it in its row starts.",
                RunControl::Paused => " It is on hold, and its row goes on without it.",
                RunControl::Active | RunControl::Cancelled => "",
            };
        }
        // It is always one line, so that the cards are at the same place for every handoff.
        let color = Tone::of(ui).weak();
        ui.add(Label::new(RichText::new(about).color(color)).truncate());
        ui.add_space(12.0);
        for task in &run.tasks {
            self.show_step(ui, run, task, now);
            ui.add_space(6.0);
        }
    }

    /// Draws facts about the other runs that come before `run` or worked next to it.
    fn show_neighbors(&mut self, ui: &mut Ui, run: &Run) {
        let known = |id: &&String| self.state.runs.contains_key(*id);
        let before: Vec<String> = run.after.iter().filter(known).cloned().collect();
        let attempts = self.state.attempts.values();
        let attempts = attempts.filter(|attempt| attempt.run == run.id);
        let near: BTreeSet<String> = attempts
            .flat_map(|attempt| engine::neighbors(&self.state, attempt).into_keys())
            .collect();
        let near: Vec<String> = near.into_iter().collect();
        for (words, ids) in [("Comes after", &before), ("Ran next to", &near)] {
            if !ids.is_empty() {
                let names = ids.iter().map(|id| quoted(&self.title_of(id)));
                let names = names.collect::<Vec<_>>().join(", ");
                plan::fact(ui, words, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        self.show_mentions(ui, &names, ids, |piece| RichText::new(piece));
                    });
                });
            }
        }
    }

    /// Draws the button that starts `run` now, if it only waits for its turn or its time.
    fn offer_start(&mut self, ui: &mut Ui, run: &Run, now: Timestamp) {
        let pending = current_task(run).filter(|task| task.status == TaskStatus::Pending);
        let wait = pending.and_then(|task| engine::waiting_reason(&self.state, run, task, now));
        let place = match wait {
            Some(Wait::Run { .. } | Wait::Start(_) | Wait::Beside(_) | Wait::Behind(_))
                if !run.has_started() =>
            {
                Some(Arrangement::default())
            }
            Some(Wait::ProviderBusy { .. } | Wait::Workspace { .. }) => None,
            // Work that needs the machine for itself waits in any case.
            Some(Wait::Machine { .. }) if !run.parallel => None,
            _ => return,
        };
        let hint = "Runs it at the same time as others. If they change the same files, they can get in \
            each other's way.";
        if theme::link(ui, "Start it now")
            .on_hover_text(hint)
            .clicked()
        {
            let mut requests = Vec::new();
            if let Some(place) = place {
                requests.push(Request::Arrange {
                    run: run.id.clone(),
                    provider: None,
                    place,
                });
            }
            requests.push(Request::SetParallel {
                run: run.id.clone(),
                parallel: true,
            });
            self.change(requests);
        }
    }

    /// Draws what a person can do with `run` as a whole, from the right to the left.
    fn show_actions(&mut self, ui: &mut Ui, run: &Run, now: Timestamp) {
        ui.spacing_mut().item_spacing.x = 4.0;
        // The one that every handoff has comes first, so that it never moves.
        if theme::icon(ui, Icon::Copy, "Copy the report").clicked() {
            ui.ctx().copy_text(report::render(&self.state, run, now));
        }
        if !self.is_online() || run.is_over() {
            return;
        }
        if theme::icon(ui, Icon::Bin, "Cancel this handoff").clicked() {
            self.cancelling = Some(run.id.clone());
        }
        if run.is_held() {
            if theme::icon(ui, Icon::Play, "Continue").clicked() {
                self.send(Request::Resume {
                    run: run.id.clone(),
                });
            }
            return;
        }
        let button = theme::icon(ui, Icon::Pause, "Put on hold");
        if let Some(row) = show_holds(&button) {
            self.send(Request::Pause {
                run: run.id.clone(),
                row,
            });
        }
        ui.add_space(8.0);
        self.offer_start(ui, run, now);
    }

    /// Draws one `task` of `run`, with everything about it if it is selected.
    fn show_step(&mut self, ui: &mut Ui, run: &Run, task: &Task, now: Timestamp) {
        let open = self.task.as_ref() == Some(&task.spec.id);
        let tone = tone_of(&task.spec.provider);
        if !open || ui.available_width() < WIDE {
            theme::on_card(ui, tone, |ui| {
                self.show_work(ui, run, task, now);
                if open {
                    title(ui, "Instructions");
                    show_brief(ui, task);
                }
            });
            return;
        }
        theme::columns(ui, 2, |ui, column| {
            let tone = if column == 0 { tone } else { Tone::Paper };
            theme::on_card(ui, tone, |ui| {
                if column == 0 {
                    self.show_work(ui, run, task, now);
                } else {
                    ui.label(theme::strong("Instructions", 19.0));
                    ui.add_space(4.0);
                    show_brief(ui, task);
                }
            });
        });
    }

    /// Draws who works on `task`, how far that is and what came of it.
    fn show_work(&mut self, ui: &mut Ui, run: &Run, task: &Task, now: Timestamp) {
        let id = &task.spec.id;
        let agent = name_of(&task.spec.provider);
        let own = color_of(&task.spec.provider).bright;
        let named = Some(task).filter(|task| task.status == TaskStatus::Pending);
        let named = named.and_then(|task| self.waits_for(run, task, now));
        let (mood, state, fill, color) = match task.status {
            TaskStatus::Pending => {
                let why = match named {
                    Some(_) => "Waiting".to_owned(),
                    None => self.why(run, task, now),
                };
                (Mood::Asleep, why, Tone::of(ui).sunken(), theme::INK)
            }
            TaskStatus::Active => (Mood::Busy, "Working".to_owned(), own, theme::INK),
            TaskStatus::Done => (Mood::Awake, "Done".to_owned(), theme::VIOLET, theme::PAPER),
            TaskStatus::Partial => {
                let text = "Not finished".to_owned();
                (Mood::Asking, text, theme::YELLOW, theme::INK)
            }
            TaskStatus::Blocked => {
                let text = "Stopped".to_owned();
                (Mood::Asking, text, theme::YELLOW, theme::INK)
            }
        };
        let open = self.task.as_ref() == Some(id);
        ui.horizontal(|ui| {
            ui.set_min_height(56.0);
            theme::from_right(ui, |ui| {
                if run.tasks.len() == 1 {
                    self.show_actions(ui, run, now);
                } else {
                    let text = if open {
                        "Hide the details"
                    } else {
                        "Show the details"
                    };
                    if theme::link(ui, text).clicked() {
                        self.task = (!open).then(|| id.clone());
                        self.attempt = None;
                        self.all_steps = false;
                    }
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    self.art.head(ui, &task.spec.provider, mood, 52.0);
                    let name = if run.tasks.len() > 1 {
                        format!("{agent}: {id}")
                    } else {
                        agent.clone()
                    };
                    ui.label(theme::strong(name, 22.0));
                    theme::chip(ui, &state, fill, color);
                    if named.is_some() {
                        let why = self.why(run, task, now);
                        ui.scope(|ui| {
                            let look = |piece: &str| RichText::new(piece);
                            self.show_mentions(ui, &why, named.as_slice(), look)
                        });
                    }
                });
            });
        });
        let says_more = match task.status {
            TaskStatus::Pending => task.attempts > 0,
            TaskStatus::Active => false,
            _ => true,
        };
        if open {
            // What every handoff has comes first, so that it is always at the same place.
            ui.add_space(8.0);
            plan::show_basics(ui, task, None);
            self.show_neighbors(ui, run);
            if task.attempts > 0 || says_more {
                title(ui, "What came of it");
            }
        }
        if says_more {
            markdown::show(ui, &task.outcome);
        }
        if !open {
            return;
        }
        let attempts = self.attempts(&run.id, id).into_iter().cloned();
        let attempts: Vec<Attempt> = attempts.collect();
        if let Some(latest) = attempts.last() {
            let number = self.attempt.unwrap_or(latest.number);
            if attempts.len() > 1 {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for attempt in &attempts {
                        let text = format!("Attempt {}", attempt.number);
                        if theme::choice(ui, &text, attempt.number == number) {
                            // The latest one stays selected when a newer one appears.
                            self.attempt =
                                (attempt.number != latest.number).then_some(attempt.number);
                        }
                    }
                });
            }
            if let Some(attempt) = attempts.iter().find(|attempt| attempt.number == number) {
                let known = (number == latest.number).then_some(task.outcome.as_str());
                self.show_attempt(ui, attempt, known, now);
            }
        }
    }

    /// Draws one attempt with its evidence and what the agent did. The text `known` is on the page
    /// already.
    fn show_attempt(
        &mut self,
        ui: &mut Ui,
        attempt: &Attempt,
        known: Option<&str>,
        now: Timestamp,
    ) {
        let time = duration(attempt, now);
        let about = match &attempt.phase {
            Phase::Reserved => "It is starting.".to_owned(),
            Phase::Running { .. } => format!("Running for {time}."),
            Phase::Finished { .. } => format!("It took {time}."),
        };
        let start = moment(attempt.reserved_at, now);
        theme::note(ui, format!("Started: {start}. {about}"));
        if let Phase::Finished {
            verdict,
            result,
            gaps,
            ..
        } = &attempt.phase
        {
            // The verdict begins with the status, which only matters for the latest attempt.
            let verdict = verdict
                .split_once(": ")
                .map_or(&**verdict, |(_, text)| text);
            let shown = known.unwrap_or(verdict);
            if known.is_none() {
                markdown::show(ui, verdict);
            }
            for gap in gaps.iter().filter(|gap| !shown.contains(*gap)) {
                entry(ui, "Problem", theme::YELLOW, theme::INK, None, gap);
            }
            if let Some(result) = result {
                show_result(ui, result);
            }
        }
        // The files arrive a moment after the selection.
        if self.files.attempt != attempt.id() {
            return;
        }
        if !self.files.checks.is_empty() {
            title(ui, "Checks");
            for check in &self.files.checks {
                let (word, fill) = if check.success {
                    ("Passed", theme::VIOLET)
                } else {
                    ("Failed", theme::RED)
                };
                let at = moment(check.ended_at, now);
                entry(ui, word, fill, theme::PAPER, Some(&check.check), &at);
            }
        }
        self.show_steps(ui, name_of(&attempt.provider));
        if !self.files.errors.is_empty() {
            title(ui, "Messages of the program");
            markdown::show_code(ui, &shortened(&self.files.errors, LONG));
        }
    }

    /// Draws what the `agent` said and did, at first only the end of it.
    fn show_steps(&mut self, ui: &mut Ui, agent: String) {
        let all = self.all_steps;
        // What came back is long and rarely matters, unless it is an error.
        let is_shown = |step: &&Step| match step {
            Step::Said(text) => !text.trim().is_empty(),
            Step::Did { .. } => true,
            Step::Got { text, failed } => (all || *failed) && !text.trim().is_empty(),
        };
        let steps: Vec<&Step> = self.files.steps.iter().filter(is_shown).collect();
        if steps.is_empty() {
            return;
        }
        title(ui, &format!("What {agent} did"));
        let hidden = if all {
            0
        } else {
            steps.len().saturating_sub(RECENT)
        };
        let has_more = hidden > 0 || self.files.steps.len() > steps.len();
        let mut switched = false;
        if all || has_more {
            let text = if all {
                "Show only the end"
            } else {
                "Show everything"
            };
            switched = theme::link(ui, text).clicked();
        }
        let weak = Tone::of(ui).weak();
        for step in &steps[hidden..] {
            match step {
                Step::Said(text) => markdown::show(ui, text),
                Step::Did { action, target } => {
                    let line = target.lines().next().unwrap_or_default();
                    ui.horizontal_top(|ui| {
                        ui.add_space(4.0);
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let dot = ui.allocate_exact_size(vec2(8.0, 20.0), Sense::hover()).0;
                        ui.painter().circle_filled(dot.center(), 3.0, weak);
                        ui.label(theme::strong(action, 15.0));
                        let text = RichText::new(line).monospace().color(weak);
                        ui.add(Label::new(text).truncate());
                    });
                }
                Step::Got { text, failed } => {
                    if *failed {
                        ui.label(theme::strong("That didn't work:", 15.0).color(theme::RED));
                    }
                    markdown::show_code(ui, &shortened(text.trim(), SHORT));
                }
            }
        }
        if switched {
            self.all_steps = !all;
        }
    }
}

/// Shows the two ways to put a handoff on hold below its `button`, while that menu is open. Returns
/// whether its row should wait too, once a person chose one.
fn show_holds(button: &egui::Response) -> Option<bool> {
    let menu = egui::Popup::menu(button).frame(
        theme::card()
            .inner_margin(8)
            .corner_radius(12)
            .stroke(egui::Stroke::new(2.0, theme::INK)),
    );
    let shown = menu.show(|ui| {
        Tone::Paper.apply(ui);
        ui.set_width(380.0);
        let mut chosen = None;
        for (row, name, text) in [
            (
                false,
                "Skip this one",
                "The row goes on without it. When you continue it, it gets the next turn.",
            ),
            (
                true,
                "Stop the row here",
                "Nothing behind it in its row starts until you continue it. Other rows go on.",
            ),
        ] {
            let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 10));
            let entry = frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (area, _) = ui.allocate_exact_size(vec2(84.0, 40.0), Sense::hover());
                    paint_hold(ui, area, row);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(theme::strong(name, 17.0));
                        theme::note(ui, text);
                    });
                });
            });
            if theme::clickable(ui, &entry.response, name, false, (8, theme::INK)).clicked() {
                chosen = Some(row);
            }
        }
        chosen
    });
    shown.and_then(|shown| shown.inner)
}

/// Paints three small clips into `area`, the one in the middle on hold: either the row goes around it, or
/// it stops there.
fn paint_hold(ui: &Ui, area: egui::Rect, stops: bool) {
    let painter = ui.painter();
    let clip = |index: f32| {
        let left = area.left_bottom() + vec2(index * 28.0, -20.0);
        egui::Rect::from_min_size(left, vec2(22.0, 16.0))
    };
    let line = egui::Stroke::new(2.0, theme::INK);
    painter.rect_filled(clip(0.0), 3.0, theme::VIOLET);
    painter.rect_stroke(clip(1.0), 3.0, line, egui::StrokeKind::Inside);
    if stops {
        painter.rect_filled(clip(2.0), 3.0, theme::FAINT);
        let x = clip(1.0).right() + 3.0;
        let wall = egui::Rect::from_x_y_ranges(x - 1.5..=x + 1.5, area.y_range());
        painter.rect_filled(wall, 1.0, theme::INK);
        return;
    }
    painter.rect_filled(clip(2.0), 3.0, theme::VIOLET);
    let (from, to) = (clip(0.0).center_top(), clip(2.0).center_top());
    let high = area.top() + 6.0;
    let end = to - vec2(0.0, 3.0);
    let way = vec![
        from - vec2(0.0, 3.0),
        egui::pos2(from.x, high),
        egui::pos2(to.x, high),
        end,
    ];
    painter.add(egui::Shape::line(way, line));
    let head = vec![end + vec2(-4.0, -4.0), end, end + vec2(4.0, -4.0)];
    painter.add(egui::Shape::line(head, line));
}

/// Draws the instructions of `task`, and below them what else it has to follow.
fn show_brief(ui: &mut Ui, task: &Task) {
    plan::show_brief(ui, task);
    plan::show_rules(ui, task);
}

/// Returns the first `most` lines of `text`, and says how many follow.
fn shortened(text: &str, most: usize) -> String {
    let count = text.lines().count();
    if count <= most {
        return text.to_owned();
    }
    let start: Vec<&str> = text.lines().take(most).collect();
    format!("{}\n... {} more lines", start.join("\n"), count - most)
}

/// Draws what the agent reported.
fn show_result(ui: &mut Ui, result: &WorkerResult) {
    if !result.findings.is_empty() {
        title(ui, "Findings");
        for finding in &result.findings {
            let (word, fill, color) = match finding.severity {
                Severity::Blocking => ("Blocking", theme::RED, theme::PAPER),
                Severity::Minor => ("Minor", theme::YELLOW, theme::INK),
            };
            entry(ui, word, fill, color, None, &finding.description);
        }
    }
    if !result.decisions_needed.is_empty() {
        title(ui, "Decisions needed");
        for decision in &result.decisions_needed {
            entry(ui, "Question", theme::YELLOW, theme::INK, None, decision);
        }
    }
    if !result.acceptance.is_empty() {
        title(ui, "Done when");
        for own in &result.acceptance {
            let (word, fill) = if own.met {
                ("Met", theme::VIOLET)
            } else {
                ("Not met", theme::RED)
            };
            let name = sentence(&own.id);
            entry(ui, word, fill, theme::PAPER, Some(&name), &own.evidence);
        }
    }
}

/// Draws the title of a section with a line above it.
fn title(ui: &mut Ui, text: &str) {
    ui.add_space(12.0);
    theme::rule(ui);
    ui.add_space(8.0);
    ui.label(theme::strong(text, 19.0));
}

/// Draws an entry of a list: a short `word` in color, a `name` if there is one, and the `text`.
fn entry(ui: &mut Ui, word: &str, fill: Color32, color: Color32, name: Option<&str>, text: &str) {
    ui.horizontal_top(|ui| {
        ui.scope(|ui| {
            ui.set_width(WORDS);
            theme::chip(ui, word, fill, color);
        });
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            if let Some(name) = name {
                ui.label(theme::strong(name, 16.5));
            }
            markdown::show(ui, text);
        });
    });
    ui.add_space(4.0);
}
