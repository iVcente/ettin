//! Draws the Markdown that people and agents write: headings, lists, code, quotes and emphasis.
//!
//! It is only meant for reading. Links show their address instead of opening it, because an agent
//! may have copied them from anywhere.

use super::theme::{self, Tone};
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Frame, Label, Margin, Stroke, Ui, vec2};

/// Lines of at least this many letters were wrapped by a program, so the next one continues them.
const WRAPPED: usize = 70;

/// A part of a text that stands on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Block {
    /// A heading with its level, starting at one.
    Heading(usize, String),
    /// Ordinary text.
    Text(String),
    /// An entry of a list.
    Item {
        /// How deep it is inside other lists.
        depth: usize,
        /// The number with its dot, or nothing for a bullet.
        number: String,
        /// The text.
        text: String,
    },
    /// Lines that keep their form.
    Code(String),
    /// Text that somebody else said.
    Quote(String),
    /// A line between two parts.
    Rule,
}

/// How a piece of text looks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Style {
    /// Whether it is bold.
    strong: bool,
    /// Whether it leans.
    italic: bool,
    /// Whether it is code.
    code: bool,
}

/// Draws `text`, which wraps and can be selected.
pub(super) fn show(ui: &mut Ui, text: &str) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 7.0;
        for block in parse(text) {
            show_block(ui, &block);
        }
    });
}

/// Draws one block.
fn show_block(ui: &mut Ui, block: &Block) {
    match block {
        Block::Heading(level, text) => {
            ui.add_space(4.0);
            let size = match level {
                1 => 22.0,
                2 => 19.5,
                _ => 17.5,
            };
            show_line(ui, text, size, true);
        }
        Block::Text(text) => show_line(ui, text, 16.5, false),
        Block::Item {
            depth,
            number,
            text,
        } => {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for _ in 0..*depth {
                    ui.add_space(14.0);
                }
                let color = Tone::of(ui).text();
                if number.is_empty() {
                    let (place, _) = ui.allocate_exact_size(vec2(12.0, 21.0), egui::Sense::hover());
                    ui.painter().circle_filled(place.center(), 2.5, color);
                } else {
                    let place = vec2(20.0, 21.0);
                    let number = Label::new(theme::strong(number, 16.5));
                    ui.allocate_ui(place, |ui| {
                        ui.set_min_width(place.x);
                        ui.add(number);
                    });
                }
                show_line(ui, text, 16.5, false);
            });
        }
        Block::Code(text) => show_code(ui, text),
        Block::Quote(text) => {
            let shown = Frame::new()
                .inner_margin(Margin {
                    left: 14,
                    ..Margin::ZERO
                })
                .show(ui, |ui| show_line(ui, text, 16.5, false));
            let area = shown.response.rect;
            let edge = Stroke::new(3.0, Tone::of(ui).line());
            ui.painter().vline(area.left() + 2.0, area.y_range(), edge);
        }
        Block::Rule => theme::rule(ui),
    }
}

/// Draws lines of code on a darker area.
pub(super) fn show_code(ui: &mut Ui, text: &str) {
    let frame = Frame::new()
        .fill(shade(ui))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(12, 10));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        let text = egui::RichText::new(text).monospace();
        ui.add(Label::new(text).wrap().selectable(true));
    });
}

/// Returns the color behind code.
fn shade(ui: &Ui) -> Color32 {
    Tone::of(ui).text().gamma_multiply(0.07)
}

/// Draws one paragraph.
fn show_line(ui: &mut Ui, text: &str, size: f32, strong: bool) {
    let color = Tone::of(ui).text();
    let mut job = LayoutJob::default();
    for (piece, style) in styled(text) {
        let mut format = TextFormat {
            font_id: FontId::proportional(size),
            color,
            italics: style.italic,
            ..TextFormat::default()
        };
        if style.code {
            format.font_id = FontId::monospace(size - 2.5);
            format.valign = egui::Align::Center;
            format.background = shade(ui);
            format.background_margin = Margin::symmetric(4, 0);
            format.background_corner_radius = 4.into();
        } else if style.strong || strong {
            format.font_id = theme::strong_font(size);
        }
        job.append(&piece, 0.0, format);
    }
    ui.add(Label::new(job).wrap().selectable(true));
}

/// Splits `text` into its blocks.
fn parse(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    // Whether the next line may continue the last block, and whether it needs a break before it.
    let mut open = false;
    let mut breaks = false;
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let bare = line.trim();
        if let Some(fence) = ["```", "~~~"].into_iter().find(|own| bare.starts_with(own)) {
            let inside = lines.by_ref().take_while(|line| line.trim() != fence);
            blocks.push(Block::Code(inside.collect::<Vec<_>>().join("\n")));
            open = false;
            continue;
        }
        if bare.is_empty() {
            open = false;
            continue;
        }
        let next = classify(line);
        let continued = match (blocks.last_mut(), &next) {
            (Some(Block::Text(last) | Block::Item { text: last, .. }), Block::Text(more))
            | (Some(Block::Quote(last)), Block::Quote(more))
                if open =>
            {
                last.push(if breaks { '\n' } else { ' ' });
                last.push_str(more);
                true
            }
            // Tables keep their columns when all of their lines stay together.
            (Some(Block::Code(last)), Block::Code(more)) if open => {
                last.push('\n');
                last.push_str(more);
                true
            }
            _ => false,
        };
        open = !matches!(next, Block::Heading(..) | Block::Rule);
        breaks = line.chars().count() < WRAPPED;
        if !continued {
            blocks.push(next);
        }
    }
    blocks
}

/// Returns the block that `line` would be on its own.
fn classify(line: &str) -> Block {
    let bare = line.trim();
    let depth = (line.len() - line.trim_start().len()) / 2;
    let level = bare.chars().take_while(|letter| *letter == '#').count();
    if (1..=6).contains(&level)
        && let Some(title) = bare[level..].strip_prefix(' ')
    {
        return Block::Heading(level, title.trim().to_owned());
    }
    let is_rule = |mark: char| bare.len() >= 3 && bare.chars().all(|letter| letter == mark);
    if ['-', '*', '_'].into_iter().any(is_rule) {
        return Block::Rule;
    }
    if let Some(quote) = bare.strip_prefix('>') {
        return Block::Quote(quote.trim().to_owned());
    }
    if bare.len() > 1 && bare.starts_with('|') && bare.ends_with('|') {
        return Block::Code(bare.to_owned());
    }
    for mark in ["- ", "* ", "+ "] {
        if let Some(text) = bare.strip_prefix(mark) {
            let text = text.trim_start();
            let text = text.strip_prefix("[ ] ").unwrap_or(text);
            return Block::Item {
                depth,
                number: String::new(),
                text: text.to_owned(),
            };
        }
    }
    let digits = bare.chars().take_while(char::is_ascii_digit).count();
    if (1..=3).contains(&digits)
        && let Some(text) = bare[digits..]
            .strip_prefix(". ")
            .or_else(|| bare[digits..].strip_prefix(") "))
    {
        return Block::Item {
            depth,
            number: format!("{}.", &bare[..digits]),
            text: text.trim().to_owned(),
        };
    }
    Block::Text(bare.to_owned())
}

/// Splits `text` where its look changes.
fn styled(text: &str) -> Vec<(String, Style)> {
    let mut pieces: Vec<(String, Style)> = Vec::new();
    let mut style = Style::default();
    let mut current = String::new();
    let mut rest = text;
    let mut before = ' ';
    let mut finish = |current: &mut String, style: Style| {
        if !current.is_empty() {
            pieces.push((std::mem::take(current), style));
        }
    };
    while let Some(letter) = rest.chars().next() {
        if letter == '`'
            && let Some(end) = rest[1..].find('`')
        {
            finish(&mut current, style);
            let code = Style {
                code: true,
                ..style
            };
            finish(&mut rest[1..=end].to_owned(), code);
            rest = &rest[end + 2..];
            before = '`';
            continue;
        }
        if letter == '['
            && let Some((name, address, after)) = link(rest)
        {
            current.push_str(name);
            if name != address {
                current.push_str(&format!(" ({address})"));
            }
            rest = after;
            before = ')';
            continue;
        }
        let mark = ["**", "__", "*", "_"]
            .into_iter()
            .find(|mark| rest.starts_with(mark));
        if let Some(mark) = mark {
            let after = &rest[mark.len()..];
            let on = if mark.len() == 2 {
                &mut style.strong
            } else {
                &mut style.italic
            };
            let next = after.chars().next().unwrap_or(' ');
            // Names like `a_b` and sums like `2 * 3` use the same letters.
            let opens =
                !*on && !before.is_alphanumeric() && !next.is_whitespace() && after.contains(mark);
            let closes = *on && !before.is_whitespace() && !next.is_alphanumeric();
            if opens || closes {
                let old = !opens;
                *on = opens;
                let mut earlier = style;
                if mark.len() == 2 {
                    earlier.strong = old;
                } else {
                    earlier.italic = old;
                }
                finish(&mut current, earlier);
                rest = after;
                continue;
            }
            current.push_str(mark);
            rest = after;
            before = '*';
            continue;
        }
        current.push(letter);
        before = letter;
        rest = &rest[letter.len_utf8()..];
    }
    finish(&mut current, style);
    pieces
}

/// Returns the name and the address of the link at the start of `text`, and what follows it.
fn link(text: &str) -> Option<(&str, &str, &str)> {
    let (name, rest) = text.strip_prefix('[')?.split_once("](")?;
    let (address, rest) = rest.split_once(')')?;
    let is_plain = !name.contains(['[', ']']) && !address.contains(char::is_whitespace);
    is_plain.then_some((name, address, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that every kind of block is recognized, and which lines belong together.
    #[test]
    fn blocks_are_found() {
        let long = "x".repeat(WRAPPED);
        let text = format!(
            "# Goal\n{long}\nmore\nnew line\n\n- one\n  - two\n    still two\n12. three\n```rust\nlet a = 1;\n\n# no title\n```\n> said\n---\n| a | b |\n|---|---|\n#hash"
        );
        let item = |depth, number: &str, text: &str| Block::Item {
            depth,
            number: number.to_owned(),
            text: text.to_owned(),
        };
        let expected = [
            Block::Heading(1, "Goal".to_owned()),
            Block::Text(format!("{long} more\nnew line")),
            item(0, "", "one"),
            item(1, "", "two\nstill two"),
            item(0, "12.", "three"),
            Block::Code("let a = 1;\n\n# no title".to_owned()),
            Block::Quote("said".to_owned()),
            Block::Rule,
            Block::Code("| a | b |\n|---|---|".to_owned()),
            Block::Text("#hash".to_owned()),
        ];
        assert_eq!(parse(&text), expected);
    }

    /// Checks emphasis, code and links, and that names and sums stay as they are.
    #[test]
    fn looks_change_inside_a_line() {
        let plain = Style::default();
        let (strong, italic, code) = (
            Style {
                strong: true,
                ..plain
            },
            Style {
                italic: true,
                ..plain
            },
            Style {
                code: true,
                ..plain
            },
        );
        let look = |text: &str| styled(text);
        let own = |pieces: &[(&str, Style)]| {
            let pieces = pieces.iter();
            pieces
                .map(|(text, style)| ((*text).to_owned(), *style))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            look("a **b c** _d_ `e_*f`."),
            own(&[
                ("a ", plain),
                ("b c", strong),
                (" ", plain),
                ("d", italic),
                (" ", plain),
                ("e_*f", code),
                (".", plain),
            ])
        );
        for text in [
            "snake_case_name",
            "2 * 3 * 4",
            "**open",
            "a ` b",
            "\u{e4}\u{201c}*",
        ] {
            assert_eq!(look(text), own(&[(text, plain)]), "{text}");
        }
        assert_eq!(
            look("[the page](https://a.b/c) ends"),
            own(&[("the page (https://a.b/c) ends", plain)])
        );
    }
}
