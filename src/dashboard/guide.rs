//! The page that explains ettin and offers a first try.

use super::{Command, Dashboard, Mood, theme};
use egui::Ui;

/// The steps of the explanation: who shows it, a title and a text.
const STEPS: [(&str, Mood, &str, &str); 6] = [
    (
        "claude",
        Mood::Asking,
        "You write a handoff",
        "A handoff is a piece of work with everything an agent has to know: what to do, what to leave \
        alone, and how to tell that it's done. You can also ask Claude or Codex in one of your own \
        sessions to write handoffs for ettin.",
    ),
    (
        "codex",
        Mood::Busy,
        "An agent does it alone",
        "ettin starts Claude Code or Codex with your subscription. Nobody has to watch, and finished \
        work waits for you in the list.",
    ),
    (
        "claude",
        Mood::Busy,
        "In turn, or all at the same time",
        "Usually an agent does one handoff after the other, and two agents don't edit the same folder at \
        once. Tick \"Run at the same time as others\" in a handoff and it starts without waiting. Then \
        several Claudes can work side by side, also in the same folder. ettin doesn't keep them apart, so \
        give each one its own files to change.",
    ),
    (
        "codex",
        Mood::Asking,
        "The handoff decides about the model",
        "A model or an effort that is written in the handoff always wins. If it says nothing, ettin takes \
        what you choose when you let it start, then what you chose when you set up ettin, and in the end \
        the default of Claude Code or Codex.",
    ),
    (
        "codex",
        Mood::Awake,
        "Another one can check it",
        "Open a handoff and press \"Check this work\". That adds a second handoff, which only reads. If \
        it finds a problem, the first one goes back once to be fixed.",
    ),
    (
        "claude",
        Mood::Asleep,
        "The page turns yellow when it needs you",
        "An agent has a question, ran out of credit, or something wants to start. When the page is violet, \
        you can leave it alone.",
    ),
];

impl Dashboard {
    /// Draws the page.
    pub(super) fn show_guide(&mut self, ui: &mut Ui) {
        theme::title(ui, "How ettin works", 46.0);
        ui.add_space(16.0);
        for (provider, mood, title, text) in STEPS {
            ui.horizontal_top(|ui| {
                self.art.head(ui, provider, mood, 72.0);
                ui.vertical(|ui| {
                    ui.set_max_width(640.0);
                    theme::title(ui, title, 22.0);
                    theme::note(ui, text);
                });
            });
            ui.add_space(14.0);
        }
        theme::on_card(ui, |ui| {
            theme::title(ui, "Try it with a small handoff", 24.0);
            theme::note(
                ui,
                "One agent writes a short poem, another one checks it. It happens in a folder of its own, \
                takes a few minutes and uses a little of your subscription. Nothing starts before you say \
                yes.",
            );
            ui.add_space(6.0);
            let online = self.is_online();
            ui.add_enabled_ui(online, |ui| {
                if theme::action(ui, "Try it").clicked() {
                    self.command(Command::Practice);
                }
            });
            if !online {
                theme::note(ui, "Turn ettin on first.");
            }
        });
    }
}
