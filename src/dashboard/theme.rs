//! The look of the window: big type on yellow when a project needs a person, on violet when it
//! doesn't.
//!
//! Orange and blue belong to the agents. Pages about ettin itself are on pink.
//! Every color has a named role here. No other module spells one out.

use egui::emath::GuiRounding;
use egui::epaint::text::{FontTweak, VariationCoords};
use egui::{
    Align, Button, Color32, ComboBox, CornerRadius, CursorIcon, FontData, FontFamily, FontId,
    Frame, Label, Layout, Margin, Pos2, Rect, Response, RichText, Stroke, TextEdit, TextStyle, Ui,
    Vec2, Visuals, vec2,
};
use std::path::PathBuf;

/// Instrument Sans in all weights. Its license is next to the file.
const FONT: &[u8] = include_bytes!("../../assets/font/InstrumentSans.ttf");

/// Text on bright surfaces, and the bar with the projects.
pub const INK: Color32 = Color32::from_rgb(0x15, 0x14, 0x0F);
/// Text on dark surfaces.
pub const PAPER: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
/// The fill of cards and fields.
pub const CARD: Color32 = Color32::from_rgb(0xE6, 0xDB, 0xFF);
/// The background when something needs a person, and the main action everywhere else.
pub const YELLOW: Color32 = Color32::from_rgb(0xFF, 0xD2, 0x1F);
/// The background when nothing needs a person.
pub const VIOLET: Color32 = Color32::from_rgb(0x55, 0x2A, 0xA8);
/// Sunken surfaces on [`VIOLET`], such as the timeline.
pub const DEEP: Color32 = Color32::from_rgb(0x3E, 0x1C, 0x80);
/// Lines and outlines on [`VIOLET`].
pub const LINE: Color32 = Color32::from_rgb(0xA6, 0x8A, 0xDD);
/// Times on the timeline.
pub const LILAC: Color32 = Color32::from_rgb(0xDD, 0xCF, 0xFA);
/// The background of pages about ettin itself.
pub const PINK: Color32 = Color32::from_rgb(0xFF, 0xB8, 0xCE);
/// Everything that belongs to Claude.
pub const ORANGE: Shades = Shades {
    light: Color32::from_rgb(0xFF, 0xC8, 0x94),
    bright: Color32::from_rgb(0xFF, 0x96, 0x3A),
    dark: Color32::from_rgb(0x9C, 0x4F, 0x1C),
};
/// Everything that belongs to Codex.
pub const BLUE: Shades = Shades {
    light: Color32::from_rgb(0xA9, 0xCD, 0xFF),
    bright: Color32::from_rgb(0x55, 0xA0, 0xFF),
    dark: Color32::from_rgb(0x2C, 0x5C, 0xA8),
};
/// Secondary text on [`INK`].
pub const FAINT: Color32 = Color32::from_rgb(0xC9, 0xC6, 0xBA);
/// Secondary text on [`CARD`].
pub const GRAY: Color32 = Color32::from_rgb(0x54, 0x47, 0x7A);
/// Failures on [`CARD`].
pub const RED: Color32 = Color32::from_rgb(0xB4, 0x23, 0x18);

/// Sunken surfaces on [`CARD`], and fields and lists below the pointer.
pub const WASH: Color32 = Color32::from_rgb(0xD6, 0xC7, 0xFA);

/// The shades of the color of an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shades {
    /// The usual one, for cards and for work that waits.
    pub light: Color32,
    /// The one that stands out, for work that goes on now.
    pub bright: Color32,
    /// The one that steps back, for finished work. Its text is [`PAPER`], and [`INK`] on the others.
    pub dark: Color32,
}

/// The name of the font for titles and buttons.
const STRONG: &str = "strong";

/// What a surface says, which decides its colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Something needs a person.
    Loud,
    /// Everything goes on by itself.
    Calm,
    /// It is about ettin itself, not about any work.
    Quiet,
    /// A card or a dialog on top of any other.
    Paper,
    /// A card about the work of Claude.
    Claude,
    /// A card about the work of Codex.
    Codex,
}

impl Tone {
    /// Returns the tone of the surface that `ui` draws on.
    pub fn of(ui: &Ui) -> Self {
        match ui.visuals().panel_fill {
            YELLOW => Self::Loud,
            PINK => Self::Quiet,
            CARD => Self::Paper,
            fill if fill == ORANGE.light => Self::Claude,
            fill if fill == BLUE.light => Self::Codex,
            _ => Self::Calm,
        }
    }

    /// Returns the background.
    pub fn fill(self) -> Color32 {
        match self {
            Self::Loud => YELLOW,
            Self::Calm => VIOLET,
            Self::Quiet => PINK,
            Self::Paper => CARD,
            Self::Claude => ORANGE.light,
            Self::Codex => BLUE.light,
        }
    }

    /// Returns the color of text.
    pub fn text(self) -> Color32 {
        match self {
            Self::Calm => PAPER,
            Self::Loud | Self::Quiet | Self::Paper | Self::Claude | Self::Codex => INK,
        }
    }

    /// Returns the color of secondary text.
    pub fn weak(self) -> Color32 {
        match self {
            Self::Calm => Color32::from_rgb(0xE4, 0xDA, 0xF8),
            Self::Loud => Color32::from_rgb(0x46, 0x3C, 0x10),
            Self::Quiet => Color32::from_rgb(0x5A, 0x33, 0x41),
            Self::Paper => GRAY,
            Self::Claude => Color32::from_rgb(0x5E, 0x37, 0x16),
            Self::Codex => Color32::from_rgb(0x24, 0x41, 0x6B),
        }
    }

    /// Returns the colors of lines between rows.
    pub fn line(self) -> Color32 {
        match self {
            Self::Calm => LINE,
            Self::Loud => Color32::from_rgb(0xB0, 0x8E, 0x0A),
            Self::Quiet => Color32::from_rgb(0xD9, 0x8A, 0xA5),
            Self::Paper => Color32::from_rgb(0xC3, 0xB1, 0xEE),
            Self::Claude => Color32::from_rgb(0xDE, 0x9C, 0x60),
            Self::Codex => Color32::from_rgb(0x78, 0xA5, 0xE2),
        }
    }

    /// Returns the fill of sunken surfaces on a card.
    pub fn sunken(self) -> Color32 {
        match self {
            Self::Claude => Color32::from_rgb(0xF8, 0xB5, 0x79),
            Self::Codex => Color32::from_rgb(0x90, 0xBB, 0xF6),
            _ => WASH,
        }
    }

    /// Returns the look of the main action, at rest and below the pointer.
    fn action(self) -> [Look; 2] {
        match self {
            Self::Calm => [Look::filled(YELLOW, INK), Look::filled(CARD, INK)],
            _ => {
                let lighter = Color32::from_rgb(0x4A, 0x46, 0x38);
                [Look::filled(INK, PAPER), Look::filled(lighter, PAPER)]
            }
        }
    }

    /// Makes everything that `ui` draws from now on fit this surface.
    pub fn apply(self, ui: &mut Ui) {
        self.color(ui.visuals_mut());
    }

    /// Sets the colors of `visuals`.
    fn color(self, visuals: &mut Visuals) {
        visuals.panel_fill = self.fill();
        visuals.override_text_color = Some(self.text());
        // Hints stand in fields of the same color on every page.
        visuals.weak_text_color = Some(GRAY);
        visuals.extreme_bg_color = CARD;
        visuals.window_fill = DEEP;
        visuals.window_stroke = Stroke::new(1.0, LINE);
        visuals.selection.bg_fill = Color32::from_rgb(0x8A, 0x63, 0xD6);
        visuals.selection.stroke = Stroke::new(2.0, self.text());
        let widgets = &mut visuals.widgets;
        widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.line());
        widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text());
        visuals.interact_cursor = Some(CursorIcon::PointingHand);
        for (state, fill) in [
            (&mut widgets.inactive, CARD),
            (&mut widgets.hovered, WASH),
            (&mut widgets.active, WASH),
            (&mut widgets.open, CARD),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.fg_stroke = Stroke::new(2.0, INK);
            // Fields on cards would have no edge without it.
            let color = if self == Self::Calm { CARD } else { INK };
            // Buttons count the outline into their size, so it is as wide in every state.
            state.bg_stroke = Stroke::new(1.0, color);
            state.corner_radius = CornerRadius::same(8);
            state.expansion = 0.0;
        }
    }
}

/// How a button looks in one state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    /// The background.
    pub fill: Color32,
    /// The text.
    pub text: Color32,
    /// The outline, which is always there so that all states have the same size.
    pub edge: Color32,
}

impl Look {
    /// Returns the look of a button that is one area of color.
    pub fn filled(fill: Color32, text: Color32) -> Self {
        Self {
            fill,
            text,
            edge: fill,
        }
    }
}

/// Returns the frame of a whole page in `tone`.
pub fn page(tone: Tone) -> Frame {
    Frame::new()
        .fill(tone.fill())
        .inner_margin(Margin::symmetric(44, 32))
}

/// Draws a whole page in `tone` that scrolls up to its edges.
pub fn scroll_page<R>(ui: &mut Ui, tone: Tone, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let panel = egui::CentralPanel::default().frame(Frame::new().fill(tone.fill()));
    let shown = panel.show(ui, |ui| {
        tone.apply(ui);
        let area = egui::ScrollArea::vertical().auto_shrink(false);
        area.show(ui, |ui| page(tone).show(ui, contents).inner)
            .inner
    });
    shown.inner
}

/// Returns the frame of a dialog.
pub fn dialog() -> Frame {
    card().inner_margin(Margin::same(28))
}

/// Returns the frame of a card.
pub fn card() -> Frame {
    Frame::new()
        .fill(CARD)
        .inner_margin(Margin::symmetric(22, 18))
        .corner_radius(CornerRadius::same(14))
}

/// Draws `count` columns next to each other, each with its number, whose text keeps its own spaces.
pub fn columns(ui: &mut Ui, count: usize, mut contents: impl FnMut(&mut Ui, usize)) {
    ui.columns(count, |columns| {
        for (index, ui) in columns.iter_mut().enumerate() {
            // Otherwise, every line gets stretched to the whole width.
            ui.with_layout(egui::Layout::top_down(Align::LEFT), |ui| {
                contents(ui, index)
            });
        }
    });
}

/// Draws `contents` on a card in `tone` that is as wide as there is room.
pub fn on_card<R>(ui: &mut Ui, tone: Tone, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let card = card().fill(tone.fill()).show(ui, |ui| {
        tone.apply(ui);
        ui.set_width(ui.available_width());
        contents(ui)
    });
    card.inner
}

/// Returns the font of titles and buttons in `size`.
pub fn strong_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(STRONG.into()))
}

/// Returns text in the font of titles and buttons.
pub fn strong(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(strong_font(size))
}

/// Draws a title that wraps.
pub fn title(ui: &mut Ui, text: impl Into<String>, size: f32) -> Response {
    let text = strong(text, size).line_height(Some(size * 1.12));
    // Large letters look too far apart without this.
    ui.add(Label::new(text.extra_letter_spacing(size * -0.025)).wrap())
}

/// Draws the question of a page, which gets smaller the longer it is.
pub fn headline(ui: &mut Ui, text: &str) {
    let size = match text.chars().count() {
        0..=48 => 66.0,
        49..=90 => 50.0,
        91..=170 => 36.0,
        _ => 26.0,
    };
    let room = (ui.available_width() / 900.0).clamp(0.6, 1.0);
    title(ui, text, size * room);
}

/// Draws secondary text that wraps.
pub fn note(ui: &mut Ui, text: impl Into<String>) -> Response {
    let text = RichText::new(text).color(Tone::of(ui).weak());
    ui.add(Label::new(text).wrap())
}

/// Draws a short `text` on a small area of color.
pub fn chip(ui: &mut Ui, text: &str, fill: Color32, color: Color32) {
    let room = ui.available_width() - 16.0;
    let text = egui::WidgetText::from(strong(text, 14.5).color(color));
    let cut = Some(egui::TextWrapMode::Truncate);
    let text = text.into_galley(ui, cut, room, TextStyle::Body);
    let size = text.size() + vec2(16.0, 2.0);
    let (area, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text.text()));
    ui.painter().rect_filled(area, 6, fill);
    ui.painter().galley(area.min + vec2(8.0, 1.0), text, color);
}

/// Draws the button of the main action.
pub fn action(ui: &mut Ui, text: &str) -> Response {
    let looks = Tone::of(ui).action();
    button(ui, text, 18.0, vec2(90.0, 50.0), looks)
}

/// Draws the button of another action.
pub fn outline(ui: &mut Ui, text: &str) -> Response {
    let tone = Tone::of(ui);
    let color = tone.text();
    let rest = Look {
        fill: Color32::TRANSPARENT,
        text: color,
        edge: color,
    };
    let looks = [rest, Look::filled(color, tone.fill())];
    button(ui, text, 18.0, vec2(90.0, 50.0), looks)
}

/// Draws a button that has the first of the `looks` at rest and the second one below the pointer.
pub fn button(ui: &mut Ui, text: &str, size: f32, room: Vec2, looks: [Look; 2]) -> Response {
    // The layout around a button also decides where its text stands, and only a row centers it.
    if ui.layout().is_vertical() && ui.layout().horizontal_align() == Align::LEFT && room.y > 40.0 {
        return ui
            .horizontal(|ui| button(ui, text, size, room, looks))
            .inner;
    }
    let look = looks[usize::from(is_next_hovered(ui))];
    let button = Button::new(strong(text, size).color(look.text))
        .fill(look.fill)
        .stroke(Stroke::new(2.0, look.edge));
    ui.add(button.min_size(room).corner_radius(10))
}

/// Draws a small button for one of several choices, and returns true if it was clicked.
pub fn choice(ui: &mut Ui, text: &str, chosen: bool) -> bool {
    let color = Tone::of(ui).text();
    let on = Look::filled(INK, PAPER);
    let off = Look {
        fill: Color32::TRANSPARENT,
        text: color,
        edge: Tone::of(ui).line(),
    };
    let below = Look {
        fill: color.gamma_multiply(0.1),
        ..off
    };
    let looks = if chosen { [on, on] } else { [off, below] };
    button(ui, text, 16.0, vec2(0.0, 40.0), looks).clicked()
}

/// Draws a switch between `tabs`, the last of which is on the left if `ui` begins at the right. Returns
/// the one that is open afterwards.
pub fn tabs<T: Copy + PartialEq, const N: usize>(ui: &mut Ui, tabs: [(&str, T); N], open: T) -> T {
    let mut next = open;
    let frame = Frame::new()
        .fill(DEEP)
        .corner_radius(12)
        .inner_margin(Margin::same(4));
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (name, tab) in tabs {
            let on = Look::filled(CARD, INK);
            let off = Look::filled(DEEP, PAPER);
            let below = Look::filled(VIOLET, PAPER);
            let looks = if tab == open { [on, on] } else { [off, below] };
            if button(ui, name, 16.0, vec2(84.0, 42.0), looks).clicked() {
                next = tab;
            }
        }
    });
    next
}

/// Returns true if the pointer is on the widget that `ui` draws next.
fn is_next_hovered(ui: &Ui) -> bool {
    let known = ui.ctx().read_response(ui.next_auto_id());
    known.is_some_and(|response| response.hovered() && response.enabled())
}

/// Tints `area` while the pointer is on it. The color is that of the text on it.
fn tint(ui: &Ui, area: Rect, round: u8, color: Color32) {
    let color = color.gamma_multiply(0.1);
    ui.painter().rect_filled(area, round, color);
}

/// Tints the `area` of a word below the pointer.
pub fn tint_text(ui: &Ui, area: Rect) {
    tint(ui, area.expand2(vec2(3.0, 1.0)), 5, Tone::of(ui).text());
}

/// Draws an action that looks like an underlined word.
pub fn link(ui: &mut Ui, text: &str) -> Response {
    let color = Tone::of(ui).text();
    let hovered = is_next_hovered(ui);
    let text = strong(text, 16.0).color(color).underline();
    let link = ui.add(Button::new(text).frame(false));
    if hovered {
        tint(ui, link.rect.expand2(vec2(5.0, 3.0)), 6, color);
    }
    link
}

/// What the picture on a small button shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// Two bars.
    Pause,
    /// A triangle.
    Play,
    /// Two sheets.
    Copy,
    /// A bin.
    Bin,
    /// An X.
    Cross,
}

/// Draws a small button with a picture. Its `name` appears below the pointer.
pub fn icon(ui: &mut Ui, icon: Icon, name: &str) -> Response {
    let (area, response) = ui.allocate_exact_size(vec2(40.0, 40.0), egui::Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name));
    let color = Tone::of(ui).text();
    if response.hovered() || response.has_focus() {
        tint(ui, area, 10, color);
    }
    let center = area.center().round_to_pixels(ui.pixels_per_point());
    let painter = ui.painter();
    let line = Stroke::new(2.0, color);
    let inside = egui::StrokeKind::Inside;
    let at = |x: f32, y: f32| center + vec2(x, y);
    match icon {
        Icon::Pause => {
            for x in [-4.5, 4.5] {
                let bar = Rect::from_center_size(at(x, 0.0), vec2(4.0, 16.0));
                painter.rect_filled(bar, 1, color);
            }
        }
        Icon::Play => {
            let points = vec![at(-5.0, -8.0), at(8.0, 0.0), at(-5.0, 8.0)];
            painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
        }
        Icon::Copy => {
            let sheet = Rect::from_min_max(at(-3.0, -4.0), at(8.0, 9.0));
            painter.rect_stroke(sheet, 2, line, inside);
            let behind = vec![at(-5.0, 4.0), at(-7.0, 4.0), at(-7.0, -8.0), at(3.0, -8.0)];
            painter.add(egui::Shape::line(behind, line));
        }
        Icon::Cross => {
            painter.line_segment([at(-5.0, -5.0), at(5.0, 5.0)], line);
            painter.line_segment([at(-5.0, 5.0), at(5.0, -5.0)], line);
        }
        Icon::Bin => {
            painter.line_segment([at(-8.0, -5.0), at(8.0, -5.0)], line);
            let handle = vec![at(-3.0, -5.0), at(-3.0, -8.0), at(3.0, -8.0), at(3.0, -5.0)];
            painter.add(egui::Shape::line(handle, line));
            let can = vec![at(-6.0, -5.0), at(-5.0, 8.0), at(5.0, 8.0), at(6.0, -5.0)];
            painter.add(egui::Shape::line(can, line));
            for x in [-2.0, 2.0] {
                painter.line_segment([at(x, -1.5), at(x, 4.5)], Stroke::new(1.5, color));
            }
        }
    }
    response.on_hover_text(name)
}

/// Makes a drawn `area` a button called `name`.
///
/// The `look` is how round its corners are and the color of the text on it.
pub fn clickable(
    ui: &Ui,
    area: &Response,
    name: &str,
    chosen: bool,
    look: (u8, Color32),
) -> Response {
    let (round, color) = look;
    let response = ui
        .interact(area.rect, area.id.with("click"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    // Without a name nobody but a mouse could find it.
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), chosen, name)
    });
    if response.has_focus() {
        let edge = Stroke::new(3.0, Tone::of(ui).text());
        let outside = egui::StrokeKind::Outside;
        ui.painter().rect_stroke(area.rect, round, edge, outside);
    }
    if response.hovered() {
        tint(ui, area.rect, round, color);
    }
    response
}

/// Returns `field` with the look of all text fields.
pub fn field(field: TextEdit<'_>) -> TextEdit<'_> {
    field
        .text_color(INK)
        .font(FontId::proportional(17.0))
        .margin(Margin::symmetric(14, 11))
}

/// Returns a list that shows `selected` while it is closed.
pub fn list(id: impl egui::AsIdSalt, selected: &str) -> ComboBox<'static> {
    ComboBox::from_id_salt(id).selected_text(RichText::new(selected).color(INK))
}

/// Draws a checkbox called `title` with a `hint` below. Returns the new value if it was clicked.
pub fn switch(ui: &mut Ui, title: &str, hint: &str, value: bool) -> Option<bool> {
    switch_if(ui, true, title, hint, value)
}

/// Draws a checkbox like switch(), which only works while it is `enabled`.
pub fn switch_if(ui: &mut Ui, enabled: bool, title: &str, hint: &str, value: bool) -> Option<bool> {
    let mut value = value;
    let changed = ui.scope(|ui| {
        if !enabled {
            ui.disable();
        }
        let changed = checkbox(ui, &mut value, strong(title, 17.0)).changed();
        if !hint.is_empty() {
            note(ui, hint);
        }
        changed
    });
    ui.add_space(8.0);
    changed.inner.then_some(value)
}

/// Draws a checkbox without anything else.
pub fn checkbox(ui: &mut Ui, value: &mut bool, title: RichText) -> Response {
    let response = ui.checkbox(value, title);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Draws an entry of a menu, and returns true if it was clicked.
pub fn entry(ui: &mut Ui, text: &str) -> bool {
    let looks = [Look::filled(CARD, INK), Look::filled(WASH, INK)];
    button(ui, text, 16.0, vec2(190.0, 38.0), looks).clicked()
}

/// Draws the round button that starts or stops something, around `center`.
///
/// It shows a triangle while that is `stopped`, and a square otherwise.
pub fn switch_button(ui: &Ui, center: Pos2, name: &str, stopped: bool, color: Color32) -> Response {
    // Between two pixels the square would be closer to one side of the circle.
    let center = center.round_to_pixels(ui.pixels_per_point());
    let area = Rect::from_center_size(center, vec2(30.0, 30.0));
    let id = ui.scope_id().with(("switch", name));
    let response = ui.interact(area, id, egui::Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name));
    let painter = ui.painter();
    if response.hovered() || response.has_focus() {
        painter.circle_filled(center, 15.0, color.gamma_multiply(0.18));
    }
    painter.circle_stroke(center, 14.0, Stroke::new(1.5, color));
    if stopped {
        let points = [vec2(-3.5, -5.5), vec2(6.0, 0.0), vec2(-3.5, 5.5)];
        let points = points.map(|point| center + point).to_vec();
        painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
    } else {
        painter.rect_filled(Rect::from_center_size(center, vec2(10.0, 10.0)), 1, color);
    }
    response
}

/// Paints a small arrow around `center` that points down if `open`, and to the right otherwise.
pub fn arrow(ui: &Ui, center: Pos2, open: bool) {
    let points = if open {
        [vec2(-5.0, -3.0), vec2(5.0, -3.0), vec2(0.0, 4.0)]
    } else {
        [vec2(-3.0, -5.0), vec2(4.0, 0.0), vec2(-3.0, 5.0)]
    };
    let points = points.map(|point| center + point).to_vec();
    let shape = egui::Shape::convex_polygon(points, FAINT, Stroke::NONE);
    ui.painter().add(shape);
}

/// Draws the title of a page with an arrow in front of it that goes back. The `hint` says where.
/// Returns true if the arrow was clicked.
pub fn title_with_back(ui: &mut Ui, text: impl Into<String>, size: f32, hint: &str) -> bool {
    let shown = ui.horizontal_top(|ui| {
        let (area, response) = ui.allocate_exact_size(vec2(32.0, 48.0), egui::Sense::click());
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), hint));
        let color = Tone::of(ui).text();
        let center = area.left_center() + vec2(12.0, 0.0);
        let center = center.round_to_pixels(ui.pixels_per_point());
        if response.hovered() || response.has_focus() {
            let painter = ui.painter();
            painter.circle_filled(center, 22.0, color.gamma_multiply(0.15));
        }
        let edge = Stroke::new(3.0, color);
        let point = |x, y| center + vec2(x, y);
        let head = vec![point(-2.0, -9.0), point(-11.0, 0.0), point(-2.0, 9.0)];
        ui.painter().add(egui::Shape::line(head, edge));
        let tail = [point(-10.0, 0.0), point(11.0, 0.0)];
        ui.painter().line_segment(tail, edge);
        ui.vertical(|ui| title(ui, text, size));
        response.on_hover_text(hint).clicked()
    });
    shown.inner
}

/// Draws a line between rows.
pub fn rule(ui: &mut Ui) {
    ui.add(egui::Separator::default().spacing(1.0));
}

/// Draws `contents` from the right edge.
pub fn from_right<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    ui.with_layout(Layout::right_to_left(Align::Center), contents)
        .inner
}

/// Returns the font in a form that gets aligned to the pixels of the screen.
///
/// It has no instructions for that, only a table `prep` that says so. As long as it is there, egui
/// follows it and doesn't align anything itself, which blurs small letters.
fn alignable_font() -> Vec<u8> {
    let mut font = FONT.to_vec();
    // The list of tables starts after 12 bytes and has 16 for each, which begin with the name.
    let count = usize::from(u16::from_be_bytes([font[4], font[5]]));
    for table in font[12..].chunks_exact_mut(16).take(count) {
        if table.starts_with(b"prep") {
            table[..4].copy_from_slice(b"xrep");
        }
    }
    font
}

/// Adds the font of the window, with the ones of Windows for letters that it lacks.
fn install_fonts(context: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let inside = fonts.families[&FontFamily::Proportional].clone();
    let folder = std::env::var_os("WINDIR").map_or_else(PathBuf::new, PathBuf::from);
    for (family, weight, file) in [
        (FontFamily::Proportional, 450.0, "segoeui.ttf"),
        (FontFamily::Name(STRONG.into()), 600.0, "seguisb.ttf"),
    ] {
        let name = format!("Instrument Sans {weight}");
        let tweak = FontTweak {
            coords: VariationCoords::new([(b"wght", weight)]),
            ..FontTweak::default()
        };
        let data = FontData::from_owned(alignable_font()).tweak(tweak);
        fonts.font_data.insert(name.clone(), data.into());
        let mut names = vec![name];
        match std::fs::read(folder.join("Fonts").join(file)) {
            Ok(bytes) => {
                let data = FontData::from_owned(bytes);
                fonts.font_data.insert(file.to_owned(), data.into());
                names.push(file.to_owned());
            }
            Err(error) => {
                tracing::warn!(%error, file, "Could not read a font, so rare letters may be missing.");
            }
        }
        names.extend(inside.iter().cloned());
        fonts.families.insert(family, names);
    }
    context.set_fonts(fonts);
}

/// Applies the look to `context`.
pub fn install(context: &egui::Context) {
    install_fonts(context);
    context.set_theme(egui::Theme::Dark);
    context.global_style_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(14.0)),
            (TextStyle::Body, FontId::proportional(17.0)),
            (TextStyle::Button, FontId::proportional(17.0)),
            (TextStyle::Heading, strong_font(24.0)),
            (TextStyle::Monospace, FontId::monospace(13.5)),
        ]
        .into();
        // Selectable text would swallow the clicks on rows.
        style.interaction.selectable_labels = false;
        // Every hint takes the same time to appear, also right after another one.
        // Menus and dialogs are there at once. Zero would leave their first picture empty.
        style.animation_time = 0.001;
        style.interaction.tooltip_delay = 0.4;
        style.interaction.tooltip_grace_time = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
        style.spacing.item_spacing = vec2(12.0, 8.0);
        style.spacing.button_padding = vec2(16.0, 7.0);
        style.spacing.icon_width = 22.0;
        style.spacing.icon_width_inner = 12.0;
        style.spacing.interact_size.y = 32.0;
        Tone::Calm.color(&mut style.visuals);
    });
}
