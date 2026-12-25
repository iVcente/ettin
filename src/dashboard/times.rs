//! The times on the timeline, which a person adds and changes in a small dialog.

use super::timeline::{Reveal, kept};
use super::{Command, Dashboard, clock_time, theme};
use crate::ipc::Request;
use crate::model::Run;
use egui::{Align2, Id, Modal, TextEdit, vec2};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use theme::Tone;

/// How many days ahead a handoff can start.
const DAYS: usize = 14;

/// The height of the row with the day and the time.
const ROW: f32 = 44.0;

/// The dialog about a time.
#[derive(Debug)]
pub(super) struct TimeDialog {
    /// The project whose timeline it is on.
    project: String,
    /// The time that is changed, or `None` for a new one.
    old: Option<Timestamp>,
    /// The day, counted from today.
    day: usize,
    /// The time of that day.
    time: String,
}

impl TimeDialog {
    /// Returns the local day that is `days` after the one of `now`.
    fn date(now: Timestamp, days: usize) -> Date {
        let today = TimeZone::system().to_datetime(now).date();
        (0..days).fold(today, |day, _| day.tomorrow().unwrap_or(day))
    }

    /// Returns the chosen time, or what is wrong with it.
    fn chosen(&self, now: Timestamp) -> Result<Timestamp, &'static str> {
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
}

impl Dashboard {
    /// Opens the dialog for the `old` time on the timeline of `project`, or for a new one.
    pub(super) fn open_time(&mut self, project: &str, old: Option<Timestamp>) {
        let now = self.clock.now();
        let day = old.and_then(|at| {
            let day = TimeZone::system().to_datetime(at).date();
            (0..DAYS).find(|days| TimeDialog::date(now, *days) == day)
        });
        self.timing = Some(TimeDialog {
            project: project.to_owned(),
            old,
            day: day.unwrap_or_default(),
            time: old.map_or_else(|| "23:00".to_owned(), clock_time),
        });
    }

    /// Draws the dialog about a time while it is open.
    pub(super) fn show_time_dialog(&mut self, context: &egui::Context, now: Timestamp) {
        // It is taken out, so that its answer can change everything else.
        let Some(mut own) = self.timing.take() else {
            return;
        };
        let mut decided = None;
        let mut open = true;
        let dialog = Modal::new(Id::unique("time")).frame(theme::dialog());
        let dialog = dialog.show(context, |ui| {
            Tone::Paper.apply(ui);
            ui.set_width(460.0);
            let title = if own.old.is_some() {
                "Change the time"
            } else {
                "Add a time"
            };
            theme::title(ui, title, 28.0);
            theme::note(
                ui,
                "It becomes a line on the timeline. Handoffs that you drag behind it don't start before.",
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                // The list and the field next to it have the same height.
                ui.set_min_height(ROW);
                ui.spacing_mut().interact_size.y = ROW;
                let name = |days: usize| match days {
                    0 => "Today".to_owned(),
                    1 => "Tomorrow".to_owned(),
                    _ => TimeDialog::date(now, days).strftime("%a %-d %b").to_string(),
                };
                let list = theme::list("day", &name(own.day)).width(150.0);
                list.show_ui(ui, |ui| {
                    ui.spacing_mut().interact_size.y = 34.0;
                    for day in 0..DAYS {
                        ui.selectable_value(&mut own.day, day, name(day));
                    }
                });
                let label = ui.label("at");
                let field = theme::field(TextEdit::singleline(&mut own.time));
                let field = field.min_size(vec2(0.0, ROW)).align(Align2::LEFT_CENTER);
                ui.add(field.desired_width(80.0)).labelled_by(label.id);
            });
            let chosen = own.chosen(now);
            theme::note(ui, chosen.err().unwrap_or(" "));
            ui.horizontal(|ui| {
                ui.add_enabled_ui(chosen.is_ok(), |ui| {
                    let text = if own.old.is_some() { "Save" } else { "Add it" };
                    if theme::action(ui, text).clicked() {
                        decided = Some(chosen.ok());
                    }
                });
                if own.old.is_some() && theme::outline(ui, "Remove the time").clicked() {
                    decided = Some(None);
                }
                if theme::outline(ui, "Cancel").clicked() {
                    open = false;
                }
            });
        });
        if let Some(new) = decided {
            self.change_time(&own.project, own.old, new);
        } else if open && !dialog.should_close() {
            self.timing = Some(own);
        }
    }

    /// Replaces the `old` time of `project` with the `new` one, also for the handoffs behind it.
    fn change_time(&mut self, project: &str, old: Option<Timestamp>, new: Option<Timestamp>) {
        let own = self.times.entry(project.to_owned()).or_default();
        if let Some(old) = old {
            own.remove(&old);
        }
        own.extend(new);
        self.reveal = new.map(Reveal::Time);
        let Some(old) = old.filter(|old| Some(*old) != new) else {
            return;
        };
        if let Some(place) = self.form.as_mut().and_then(|form| form.place.as_mut())
            && place.start_at == Some(old)
        {
            place.start_at = new;
        }
        let waits = |run: &&Run| run.start_at == Some(old) && !run.has_started() && !run.is_over();
        let runs = self.runs_of(project).into_iter().filter(waits);
        let requests = runs.map(|run| {
            let mut place = kept(run);
            place.start_at = new;
            Request::Arrange {
                run: run.id.clone(),
                provider: None,
                place,
            }
        });
        let requests: Vec<Request> = requests.collect();
        if !requests.is_empty() {
            self.command(Command::Change(requests));
        }
    }
}
