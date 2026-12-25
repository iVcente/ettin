//! The yellow page: what a project needs from a person, one thing at a time.

use super::mentions::quoted;
use super::project::tone_of;
use super::{Dashboard, Mood, Page, View, clock_time, name_of, plan, theme};
use crate::engine::{self, Wait};
use crate::ipc::Request;
use crate::model::{FailureKind, Phase, Run, Task, TaskStatus};
use egui::{TextEdit, Ui};
use jiff::Timestamp;
use theme::Tone;

/// Something that doesn't go on well without a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Need {
    /// A task ended without success.
    Stuck {
        /// Its run.
        run: String,
        /// The task.
        task: String,
        /// What the agent asks, if it stopped for a decision.
        question: Option<String>,
    },
    /// A provider can't be used, for example because nobody is signed in.
    Halted {
        /// The provider.
        provider: String,
        /// What happened.
        reason: String,
    },
    /// A provider reached its usage limit.
    Credit {
        /// The provider.
        provider: String,
        /// When it goes on.
        until: Timestamp,
        /// The runs that wait for it, those in the middle of their work first.
        runs: Vec<String>,
    },
    /// The time window of a run is over.
    Closed {
        /// The run.
        run: String,
    },
    /// New runs wait for an approval.
    Start {
        /// These runs.
        runs: Vec<String>,
    },
}

impl Need {
    /// Returns a few words for the side bar.
    pub(super) fn summary(&self) -> String {
        match self {
            Self::Stuck {
                question: Some(_), ..
            } => "Asks you".to_owned(),
            Self::Stuck { .. } => "Needs your help".to_owned(),
            Self::Halted { provider, .. } => format!("{} needs you", name_of(provider)),
            Self::Credit { .. } => "Out of credit".to_owned(),
            Self::Closed { .. } => "Out of time".to_owned(),
            Self::Start { runs } if runs.len() == 1 => "1 wants to start".to_owned(),
            Self::Start { runs } => format!("{} want to start", runs.len()),
        }
    }
}

impl Dashboard {
    /// Returns everything in `project` that needs a person, the most urgent first.
    pub(super) fn needs(&self, project: &str, now: Timestamp) -> Vec<Need> {
        let mut needs = Vec::new();
        let mut later = Vec::new();
        let mut credit: Vec<Need> = Vec::new();
        let mut fresh = Vec::new();
        for run in self.runs_of(project) {
            if run.is_over() || run.is_held() {
                continue;
            }
            if run.approved_at.is_none() {
                fresh.push(run.id.clone());
                continue;
            }
            for task in &run.tasks {
                if matches!(task.status, TaskStatus::Partial | TaskStatus::Blocked) {
                    needs.push(Need::Stuck {
                        run: run.id.clone(),
                        task: task.spec.id.clone(),
                        question: self.question(run, task),
                    });
                }
                if task.status != TaskStatus::Pending {
                    continue;
                }
                match engine::waiting_reason(&self.state, run, task, now) {
                    Some(Wait::ProviderHalted { provider, reason }) => {
                        let need = Need::Halted { provider, reason };
                        if !later.contains(&need) {
                            later.push(need);
                        }
                    }
                    Some(Wait::ProviderPaused { provider, until }) => {
                        let id = run.id.clone();
                        let known = credit.iter_mut().find_map(|need| match need {
                            Need::Credit {
                                provider: other,
                                runs,
                                ..
                            } if *other == provider => Some(runs),
                            _ => None,
                        });
                        match known {
                            Some(runs) if runs.contains(&id) => {}
                            Some(runs) if task.attempts > 0 => runs.insert(0, id),
                            Some(runs) => runs.push(id),
                            None => credit.push(Need::Credit {
                                provider,
                                until,
                                runs: vec![id],
                            }),
                        }
                    }
                    Some(Wait::WindowClosed) => {
                        let run = run.id.clone();
                        let need = Need::Closed { run };
                        if !later.contains(&need) {
                            later.push(need);
                        }
                    }
                    _ => {}
                }
            }
        }
        needs.append(&mut later);
        needs.append(&mut credit);
        if !fresh.is_empty() {
            needs.push(Need::Start { runs: fresh });
        }
        needs
    }

    /// Returns what the agent of `task` asked when it stopped, if it asked anything.
    fn question(&self, run: &Run, task: &Task) -> Option<String> {
        let attempts = self.attempts(&run.id, &task.spec.id);
        let Phase::Finished {
            result: Some(result),
            ..
        } = &attempts.last()?.phase
        else {
            return None;
        };
        if !result.decisions_needed.is_empty() {
            return Some(result.decisions_needed.join(" "));
        }
        (result.failure == FailureKind::Decision).then(|| result.summary.clone())
    }

    /// Draws the page about one of `needs`.
    pub(super) fn show_needs(&mut self, ui: &mut Ui, needs: &[Need], now: Timestamp) {
        self.need = self.need.min(needs.len().saturating_sub(1));
        let Some(need) = needs.get(self.need) else {
            return;
        };
        ui.horizontal(|ui| {
            if needs.len() > 1 {
                let text = format!("{} of {}", self.need + 1, needs.len());
                ui.label(theme::strong(text, 16.0));
                if theme::link(ui, "Next").clicked() {
                    self.need = (self.need + 1) % needs.len();
                }
            }
            if let Some(project) = &self.project {
                self.note_stopped(ui, project);
            }
            theme::from_right(ui, |ui| {
                if theme::link(ui, "Timeline").clicked() {
                    self.view = Some(View::Timeline);
                }
            });
        });
        match need {
            Need::Stuck {
                run,
                task,
                question,
            } => self.show_stuck(ui, run, task, question.as_deref(), now),
            Need::Halted { provider, reason } => self.show_halted(ui, provider, reason),
            Need::Credit {
                provider,
                until,
                runs,
            } => self.show_credit(ui, provider, *until, runs, now),
            Need::Closed { run } => self.show_closed(ui, run),
            Need::Start { runs } => self.show_start(ui, runs),
        }
    }

    /// Returns what the two heads do while `asking` needs the person.
    pub(super) fn moods(&self, need: Option<&Need>) -> [Mood; 2] {
        ["claude", "codex"].map(|name| {
            let own = |provider: &str| super::art::is_claude(provider) == (name == "claude");
            let mut open = self.state.open_attempts();
            let busy = open.any(|attempt| own(&attempt.provider));
            let asks = match need {
                Some(Need::Stuck { run, task, .. }) => {
                    let task = self.state.runs.get(run).and_then(|run| run.task(task));
                    task.is_some_and(|task| own(&task.spec.provider))
                }
                Some(Need::Halted { provider, .. }) => own(provider),
                _ => false,
            };
            let empty = matches!(need, Some(Need::Credit { provider, .. }) if own(provider));
            match (asks, empty, busy) {
                (true, ..) => Mood::Asking,
                (_, true, _) => Mood::Asleep,
                (_, _, true) => Mood::Busy,
                _ => Mood::Awake,
            }
        })
    }

    /// Draws what a person can do about a task that ended without success.
    fn show_stuck(
        &mut self,
        ui: &mut Ui,
        run: &str,
        task: &str,
        question: Option<&str>,
        now: Timestamp,
    ) {
        let Some(run) = self.state.runs.get(run).cloned() else {
            return;
        };
        let Some(task) = run.task(task).cloned() else {
            return;
        };
        let agent = name_of(&task.spec.provider);
        let label = match question {
            Some(question) => {
                let about = format!("{} stopped with a question", quoted(&run.title));
                self.show_about(ui, &about, &run.id);
                theme::headline(ui, question);
                "Your answer".to_owned()
            }
            None => {
                ui.label(theme::strong(format!("{agent} could not finish"), 18.0));
                theme::headline(ui, &run.title);
                theme::note(ui, &task.outcome);
                format!("What should {agent} do now?")
            }
        };
        ui.add_space(8.0);
        self.beside_giant(ui);
        let online = self.is_online();
        let key = (run.id.clone(), task.spec.id.clone());
        let label = ui.label(theme::strong(label, 17.0));
        let answer = self.answers.entry(key.clone()).or_default();
        let field = TextEdit::multiline(answer).desired_rows(2);
        ui.add(theme::field(field).desired_width(f32::INFINITY))
            .labelled_by(label.id);
        let empty = answer.trim().is_empty();
        let (run_id, task_id) = key.clone();
        ui.add_enabled_ui(online, |ui| {
            ui.horizontal_wrapped(|ui| {
                let send = if empty { "Try again" } else { "Send" };
                if theme::action(ui, send).clicked() {
                    let answer = self.answers.remove(&key).unwrap_or_default();
                    self.send(Request::Retry {
                        run: run_id.clone(),
                        task: task_id.clone(),
                        answer: Some(answer).filter(|answer| !answer.trim().is_empty()),
                    });
                }
                let hint = "Counts it as done, so that everything after it can go on.";
                let accept = theme::outline(ui, "Accept as it is").on_hover_text(hint);
                if accept.clicked() {
                    self.send(Request::Accept {
                        run: run_id.clone(),
                        task: task_id.clone(),
                    });
                }
                if question.is_none() {
                    self.offer_other(ui, &run_id, &task, now);
                }
            });
        });
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            if theme::link(ui, &format!("See what {agent} did so far")).clicked() {
                self.open_handoff(&run_id);
            }
            if online && theme::link(ui, "Cancel this handoff").clicked() {
                self.cancelling = Some(run_id.clone());
            }
        });
    }

    /// Draws the line above a headline, which is `about` the run called `id`.
    fn show_about(&mut self, ui: &mut Ui, about: &str, id: &str) {
        let named = [id.to_owned()];
        ui.horizontal_wrapped(|ui| {
            self.show_mentions(ui, about, &named, |piece| theme::strong(piece, 18.0));
        });
    }

    /// Keeps the rest of the page away from the giant in the corner.
    fn beside_giant(&self, ui: &mut Ui) {
        let room = ui.available_width();
        ui.set_max_width((room - giant_width(room) - 24.0).max(420.0).min(room));
    }

    /// Draws the button that gives `task` to another agent, if there is one.
    fn offer_other(&mut self, ui: &mut Ui, run: &str, task: &Task, now: Timestamp) {
        let Some(provider) = self.other_provider(&task.spec.provider, now) else {
            return;
        };
        let text = format!("Let {} finish it", name_of(&provider));
        if theme::outline(ui, &text).clicked() {
            self.send(Request::HandOver {
                run: run.to_owned(),
                task: task.spec.id.clone(),
                provider,
            });
        }
    }

    /// Draws what to do about a provider that can't be used.
    fn show_halted(&mut self, ui: &mut Ui, provider: &str, reason: &str) {
        let name = name_of(provider);
        theme::headline(ui, &format!("{name} can't work right now."));
        self.beside_giant(ui);
        theme::note(ui, reason);
        theme::note(
            ui,
            format!("Solve this first, for example by signing in to {name} again."),
        );
        ui.add_space(8.0);
        let online = self.is_online();
        ui.add_enabled_ui(online, |ui| {
            if theme::action(ui, "Try again").clicked() {
                let provider = provider.to_owned();
                self.send(Request::ResumeProvider { provider });
            }
        });
    }

    /// Draws what to do about a provider that is out of credit.
    fn show_credit(
        &mut self,
        ui: &mut Ui,
        provider: &str,
        until: Timestamp,
        runs: &[String],
        now: Timestamp,
    ) {
        let Some(run) = runs.first().and_then(|id| self.state.runs.get(id)).cloned() else {
            return;
        };
        let name = name_of(provider);
        let task = super::current_task(&run).cloned();
        let halfway = task.as_ref().is_some_and(|task| task.attempts > 0);
        let what = if halfway {
            "stopped halfway"
        } else {
            "has to wait"
        };
        let more = match runs.len() {
            1 => String::new(),
            count => format!(", {} more wait", count - 1),
        };
        let about = format!("{} {what}{more}", quoted(&run.title));
        self.show_about(ui, &about, &run.id);
        theme::headline(
            ui,
            &format!("{name} is out of credit until {}.", clock_time(until)),
        );
        self.beside_giant(ui);
        theme::note(ui, "It continues by itself then, and finished work stays.");
        ui.add_space(8.0);
        let online = self.is_online();
        ui.add_enabled_ui(online, |ui| {
            ui.horizontal_wrapped(|ui| {
                if let Some(task) = &task {
                    self.offer_other(ui, &run.id, task, now);
                }
                if theme::outline(ui, "Try again now").clicked() {
                    let provider = provider.to_owned();
                    self.send(Request::ResumeProvider { provider });
                }
            });
        });
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            if theme::link(ui, "See what is done so far").clicked() {
                self.open_handoff(&run.id);
            }
            if online && theme::link(ui, "Don't continue by itself").clicked() {
                let pause = |run: &String| Request::Pause {
                    run: run.clone(),
                    row: false,
                };
                self.change(runs.iter().map(pause).collect());
            }
        });
    }

    /// Draws what to do about a run whose time window is over.
    fn show_closed(&mut self, ui: &mut Ui, run: &str) {
        let Some(run) = self.state.runs.get(run).cloned() else {
            return;
        };
        let hours = run.window_hours.unwrap_or_default();
        let about = format!("{} isn't finished", quoted(&run.title));
        self.show_about(ui, &about, &run.id);
        theme::headline(ui, &format!("Its {hours} hours are over."));
        self.beside_giant(ui);
        theme::note(
            ui,
            "The handoff says that no new work starts after that. You can give it the same time again.",
        );
        ui.add_space(8.0);
        let online = self.is_online();
        ui.add_enabled_ui(online, |ui| {
            if theme::action(ui, "Go on").clicked() {
                self.send(Request::Approve {
                    run: run.id.clone(),
                    digest: run.digest.clone(),
                    choices: Default::default(),
                });
            }
        });
        if online && theme::link(ui, "Cancel this handoff").clicked() {
            self.cancelling = Some(run.id);
        }
    }

    /// Returns the request that approves `run` with the chosen models.
    fn approval(&mut self, run: &Run) -> Request {
        Request::Approve {
            run: run.id.clone(),
            digest: run.digest.clone(),
            choices: self.choices.remove(&run.id).unwrap_or_default(),
        }
    }

    /// Draws the runs that wait for an approval.
    fn show_start(&mut self, ui: &mut Ui, ids: &[String]) {
        let runs: Vec<Run> = ids
            .iter()
            .filter_map(|id| self.state.runs.get(id).cloned())
            .collect();
        let Some(first) = runs.first() else {
            return;
        };
        let project = first.project.clone();
        theme::headline(
            ui,
            &if runs.len() == 1 {
                format!("Can \u{201c}{}\u{201d} start?", first.title)
            } else {
                format!("Can these {} handoffs start?", runs.len())
            },
        );
        self.beside_giant(ui);
        let online = self.is_online();
        ui.add_enabled_ui(online, |ui| {
            let text = if runs.len() == 1 {
                "Start it"
            } else {
                "Start all"
            };
            let ids: Vec<&String> = runs.iter().map(|run| &run.id).collect();
            let mut others = self.state.runs.values();
            let has_others = others.any(|run| {
                run.approved_at.is_some() && !run.is_over() && !ids.contains(&&run.id)
            });
            let waits = runs.iter().any(|run| !run.parallel);
            let offers_both = waits && (runs.len() > 1 || has_others);
            let (mut start, mut together) = (false, false);
            ui.horizontal_wrapped(|ui| {
                start = theme::action(ui, text).clicked();
                if offers_both {
                    let text = if runs.len() == 1 {
                        "Start it next to the others"
                    } else {
                        "Start all at the same time"
                    };
                    together = theme::outline(ui, text).clicked();
                }
            });
            if offers_both {
                theme::note(
                    ui,
                    "Usually a handoff waits until its agent and its folder are free. At the same time is \
                    faster, but handoffs that change the same files can get in \
                    each other's way.",
                );
            }
            if start || together {
                let mut requests = Vec::new();
                // The first one may start before the last one is approved.
                for run in runs.iter().filter(|run| together && !run.parallel) {
                    requests.push(Request::SetParallel {
                        run: run.id.clone(),
                        parallel: true,
                    });
                }
                requests.extend(runs.iter().map(|run| self.approval(run)));
                self.change(requests);
            }
        });
        ui.add_space(8.0);
        for run in &runs {
            let first = run.tasks.first();
            let tone = first.map_or(Tone::Paper, |task| tone_of(&task.spec.provider));
            theme::on_card(ui, tone, |ui| {
                self.show_candidate(ui, run, runs.len() > 1, online)
            });
        }
        ui.add_space(4.0);
        let known = self.state.projects.get(&project);
        let automatic = known.is_some_and(|project| project.automatic);
        ui.add_enabled_ui(online, |ui| {
            let title = format!("From now on, start handoffs in {project} without asking");
            if let Some(automatic) = theme::switch(ui, &title, "", automatic) {
                self.send(Request::SetAutomatic { project, automatic });
            }
        });
    }

    /// Draws one run that waits for an approval. With `several` it gets its own button.
    fn show_candidate(&mut self, ui: &mut Ui, run: &Run, several: bool, online: bool) {
        ui.horizontal(|ui| {
            if let Some(task) = run.tasks.first() {
                self.art.head(ui, &task.spec.provider, Mood::Awake, 48.0);
            }
            ui.vertical(|ui| {
                theme::title(ui, &run.title, 20.0);
                let about = self.about(run);
                self.note_mentions(ui, &about, &run.after);
            });
        });
        ui.horizontal_wrapped(|ui| {
            let open = self.reading.as_ref() == Some(&run.id);
            let text = if open {
                "Hide the plan"
            } else {
                "Read the plan"
            };
            if theme::link(ui, text).clicked() {
                self.reading = (!open).then(|| run.id.clone());
            }
            if !online {
                return;
            }
            if several && theme::link(ui, "Start only this one").clicked() {
                let request = self.approval(run);
                self.send(request);
            }
            if theme::link(ui, "Change").clicked() {
                self.edit(run);
            }
            if theme::link(ui, "Remove").clicked() {
                self.cancelling = Some(run.id.clone());
            }
        });
        if self.reading.as_ref() != Some(&run.id) {
            return;
        }
        let choices = self.choices.entry(run.id.clone()).or_insert_with(|| {
            let tasks = run.tasks.iter();
            tasks
                .map(|task| (task.spec.id.clone(), task.choice.clone()))
                .collect()
        });
        let models = &self.models;
        for task in &run.tasks {
            theme::rule(ui);
            plan::show_task(
                ui,
                task,
                choices.get_mut(&task.spec.id).map(|choice| {
                    let models = models.get(&task.spec.provider);
                    (choice, models.map_or(&[][..], Vec::as_slice))
                }),
            );
        }
    }

    /// Returns one sentence about who does `run`, when, and what it may touch.
    fn about(&self, run: &Run) -> String {
        let mut agents: Vec<String> = run
            .tasks
            .iter()
            .map(|task| name_of(&task.spec.provider))
            .collect();
        agents.dedup();
        let edits = run.tasks.iter().flat_map(|task| &task.spec.workspaces);
        let edits = edits.filter(|workspace| workspace.access == crate::model::Access::Write);
        let mut folders: Vec<&str> = edits.map(|workspace| workspace.name.as_str()).collect();
        folders.sort_unstable();
        folders.dedup();
        let may = if folders.is_empty() {
            "only reads".to_owned()
        } else {
            format!("may edit {}", folders.join(", "))
        };
        let after = run.after.iter().map(|id| quoted(&self.title_of(id)));
        let after: Vec<String> = after.collect();
        let after = if after.is_empty() {
            String::new()
        } else {
            format!(" Starts after {}.", after.join(", "))
        };
        let together = if run.parallel {
            " Runs at the same time as others."
        } else {
            ""
        };
        let by = &run.submitted_by;
        let agents = agents.join(" and ");
        format!("{agents}, {may}. Added by {by}.{after}{together}")
    }

    /// Returns true if changes are possible.
    pub(super) fn is_online(&self) -> bool {
        self.connection == super::Connection::Running
    }

    /// Goes back to the project.
    pub(super) fn go_back(&mut self) {
        self.page = Page::Project;
    }
}

/// Returns the width of the giant on a page that is `room` wide.
pub(super) fn giant_width(room: f32) -> f32 {
    (room * 0.36).clamp(180.0, 370.0)
}
