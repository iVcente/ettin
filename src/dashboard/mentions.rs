//! Text that names handoffs, in which every name leads to its handoff.

use super::{Dashboard, theme};
use crate::engine::{self, Wait};
use crate::model::{Run, Task};
use egui::{Label, RichText, Sense, Ui};
use jiff::Timestamp;

/// Returns `title` in the quotes that mark the name of a handoff.
pub(super) fn quoted(title: &str) -> String {
    format!("\u{201c}{title}\u{201d}")
}

/// Splits `text` at the first mention of each of the `names`, which are an ID and what stands for it.
/// Every piece comes with the ID that it leads to.
fn split<'a>(text: &'a str, names: &'a [(String, String)]) -> Vec<(&'a str, Option<&'a str>)> {
    let mut found: Vec<(usize, &str, &str)> = Vec::new();
    for (id, name) in names {
        // Two handoffs can have the same name, so each takes the next free place.
        let mut places = text.match_indices(name.as_str());
        let free = places.find(|(at, _)| found.iter().all(|(other, ..)| other != at));
        found.extend(free.map(|(at, name)| (at, name, id.as_str())));
    }
    found.sort_unstable();
    let mut pieces = Vec::new();
    let mut end = 0;
    for (at, name, id) in found {
        if at < end {
            continue;
        }
        pieces.push((&text[end..at], None));
        pieces.push((name, Some(id)));
        end = at + name.len();
    }
    pieces.push((&text[end..], None));
    pieces.retain(|(piece, _)| !piece.is_empty());
    pieces
}

impl Dashboard {
    /// Draws `text`, in which the names of the `runs` lead to their pages. The `look` is that of all
    /// of its letters.
    ///
    /// It wraps where `ui` does, and is cut off at the end of the line elsewhere.
    pub(super) fn show_mentions(
        &mut self,
        ui: &mut Ui,
        text: &str,
        runs: &[String],
        look: impl Fn(&str) -> RichText,
    ) {
        let known = runs.iter().filter(|id| self.state.runs.contains_key(*id));
        let names: Vec<(String, String)> = known
            .map(|id| (id.clone(), quoted(&self.title_of(id))))
            .collect();
        ui.spacing_mut().item_spacing.x = 0.0;
        let wraps = ui.layout().main_wrap();
        let label = |piece: &str| {
            let label = Label::new(look(piece));
            if wraps { label } else { label.truncate() }
        };
        let mut clicked = None;
        for (piece, id) in split(text, &names) {
            let Some(id) = id else {
                ui.add(label(piece));
                continue;
            };
            let link = Label::new(look(piece).underline()).sense(Sense::click());
            let link = ui.add(if wraps { link } else { link.truncate() });
            let link = link.on_hover_cursor(egui::CursorIcon::PointingHand);
            if link.hovered() {
                theme::tint_text(ui, link.rect);
            }
            if link.clicked() {
                clicked = Some(id.to_owned());
            }
        }
        if let Some(id) = clicked {
            self.open_handoff(&id);
        }
    }

    /// Draws secondary text that wraps, in which the names of the `runs` lead to their pages.
    pub(super) fn note_mentions(&mut self, ui: &mut Ui, text: &str, runs: &[String]) {
        let color = theme::Tone::of(ui).weak();
        ui.horizontal_wrapped(|ui| {
            self.show_mentions(ui, text, runs, |piece| RichText::new(piece).color(color));
        });
    }

    /// Returns the run that `task` waits for, if it does.
    pub(super) fn waits_for(&self, run: &Run, task: &Task, now: Timestamp) -> Option<String> {
        match engine::waiting_reason(&self.state, run, task, now)? {
            Wait::Run { run, .. } | Wait::Beside(run) | Wait::Behind(run) => Some(run),
            Wait::Workspace { holder, .. } | Wait::Machine { holder } => {
                holder.split('/').next().map(str::to_owned)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that every name leads to its own handoff, also if two are the same.
    #[test]
    fn names_are_found() {
        let name = |id: &str, title: &str| (id.to_owned(), quoted(title));
        let names = [name("a", "Fix"), name("b", "Test"), name("c", "Fix")];
        let text = "After \u{201c}Test\u{201d}, \u{201c}Fix\u{201d} and \u{201c}Fix\u{201d}.";
        let pieces = split(text, &names);
        let links: Vec<_> = pieces.iter().filter_map(|(_, id)| *id).collect();
        assert_eq!(links, ["b", "a", "c"]);
        let whole: String = pieces.iter().map(|(piece, _)| *piece).collect();
        assert_eq!(whole, text);
        assert_eq!(split("Fix", &names), [("Fix", None)]);
    }
}
