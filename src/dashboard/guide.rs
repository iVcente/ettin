//! The page that explains ettin and offers a first try.

use super::{Command, Dashboard, Mood, theme};
use egui::Ui;

/// A step of the explanation: who shows it, a title and a text.
type Step = (&'static str, Mood, &'static str, &'static str);

/// The steps of the explanation.
const STEPS: [Step; 8] = [
    (
        "claude",
        Mood::Asking,
        "You write a handoff",
        "A handoff is a piece of work with everything an agent has to know: what to do, what to leave \
        alone, and how to tell that it's done. It can also be to check what another handoff did. You can \
        ask Claude or Codex in one of your own sessions to write handoffs for ettin.",
    ),
    (
        "codex",
        Mood::Awake,
        "You put it on the timeline",
        "Every agent has a lane, and a row of handoffs runs from left to right. Drag a handoff to change \
        the order or the agent. Add a time and drag handoffs behind it to make them wait until then.",
    ),
    (
        "claude",
        Mood::Busy,
        "Its place says when it starts",
        "The handoffs of a row run one after the other. In a row below, a handoff starts together with the \
        one above it, also between Claude and Codex. Nothing keeps handoffs apart that run at the same \
        time, so give each one its own files to change.",
    ),
    (
        "codex",
        Mood::Asleep,
        "On hold, in two ways",
        "Skip a handoff and its row goes on without it. Or stop the row there: nothing behind it starts \
        until you continue it, and a wall shows that. What stands below \
        that handoff waits too.",
    ),
    (
        "claude",
        Mood::Busy,
        "An agent does it alone",
        "ettin starts Claude Code or Codex with your subscription, and nobody has to watch. Finished work \
        is on the left of \"Now\". Click a handoff to see what the agent did.",
    ),
    (
        "codex",
        Mood::Asking,
        "The page turns yellow when it needs you",
        "An agent has a question, ran out of credit, or something wants to start. When the page is violet, \
        you can leave it alone.",
    ),
    (
        "claude",
        Mood::Awake,
        "The handoff decides about the model",
        "A model or an effort that is written in the handoff always wins. If it names none, you can choose \
        one when you let it start. Otherwise it gets the default: the one in the file config.toml if there \
        is one, or else whatever Claude Code or Codex is set to.",
    ),
    (
        "codex",
        Mood::Awake,
        "Every project starts and stops",
        "The round button next to a project lets its handoffs start, or stops it once the current work is \
        done. You can close the window meanwhile, and ettin goes on.",
    ),
];

/// From which width on the steps stand in two columns.
const WIDE: f32 = 1100.0;

impl Dashboard {
    /// Draws the page.
    pub(super) fn show_guide(&mut self, ui: &mut Ui) {
        theme::title(ui, "How ettin works", 46.0);
        ui.add_space(8.0);
        theme::on_card(ui, theme::Tone::Paper, |ui| self.show_first_try(ui));
        ui.add_space(20.0);
        let count = if ui.available_width() > WIDE { 2 } else { 1 };
        for row in STEPS.chunks(count) {
            theme::columns(ui, count, |ui, column| {
                if let Some(step) = row.get(column) {
                    self.show_guide_step(ui, step);
                }
            });
            ui.add_space(14.0);
        }
    }

    /// Draws one step of the explanation.
    fn show_guide_step(&self, ui: &mut Ui, (provider, mood, title, text): &Step) {
        ui.horizontal_top(|ui| {
            self.art.head(ui, provider, *mood, 72.0);
            ui.vertical(|ui| {
                ui.set_max_width(640.0_f32.min(ui.available_width()));
                theme::title(ui, *title, 22.0);
                theme::note(ui, *text);
            });
        });
    }

    /// Draws the offer of a first try, with its button on the right.
    fn show_first_try(&mut self, ui: &mut Ui) {
        let online = self.is_online();
        ui.horizontal(|ui| {
            // The row gets its height first, so that the button stands in its middle.
            ui.set_min_height(84.0);
            theme::from_right(ui, |ui| {
                ui.add_enabled_ui(online, |ui| {
                    if theme::action(ui, "Try it").clicked() {
                        self.command(Command::Practice);
                    }
                });
                ui.add_space(20.0);
                let below = egui::Layout::top_down(egui::Align::LEFT);
                ui.with_layout(below, |ui| {
                    ui.set_max_width(780.0_f32.min(ui.available_width()));
                    theme::title(ui, "Try it with a small handoff", 24.0);
                    let text = "One agent writes a short poem, another one checks it. It happens in a \
                        folder of its own, takes a few minutes and uses a little of your subscription. \
                        Nothing starts before you say yes.";
                    theme::note(ui, text);
                    if !online {
                        theme::note(ui, "Turn ettin on first.");
                    }
                });
            });
        });
    }
}
