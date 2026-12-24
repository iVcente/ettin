//! The look of the window: big type on yellow when a project needs a person, on blue when it doesn't.
//!
//! Every color has a named role here. No other module spells one out.

use egui::epaint::text::{FontTweak, VariationCoords};
use egui::{
    Align, Button, Color32, ComboBox, CornerRadius, FontData, FontFamily, FontId, Frame, Label,
    Layout, Margin, Response, RichText, Stroke, TextEdit, TextStyle, Ui, Visuals, vec2,
};
use std::path::PathBuf;

/// Instrument Sans in all weights. Its license is next to the file.
const FONT: &[u8] = include_bytes!("../../assets/font/InstrumentSans.ttf");

/// Text on bright surfaces, and the bar with the projects.
pub const INK: Color32 = Color32::from_rgb(0x15, 0x14, 0x0F);
/// Text on dark surfaces, and the fill of cards and fields.
pub const PAPER: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
/// The background when something needs a person, and the main action everywhere else.
pub const YELLOW: Color32 = Color32::from_rgb(0xFF, 0xD2, 0x1F);
/// The background when nothing needs a person.
pub const BLUE: Color32 = Color32::from_rgb(0x17, 0x47, 0xC9);
/// Sunken surfaces on [`BLUE`], such as the timeline.
pub const DEEP: Color32 = Color32::from_rgb(0x0F, 0x34, 0x99);
/// Lines and outlines on [`BLUE`].
pub const LINE: Color32 = Color32::from_rgb(0x7F, 0x9B, 0xE6);
/// Everything that belongs to Claude.
pub const ORANGE: Color32 = Color32::from_rgb(0xF0, 0x9A, 0x4E);
/// Everything that belongs to Codex.
pub const SKY: Color32 = Color32::from_rgb(0xA9, 0xCD, 0xFF);
/// Secondary text on [`INK`].
pub const FAINT: Color32 = Color32::from_rgb(0xC9, 0xC6, 0xBA);
/// Secondary text on [`PAPER`].
pub const GRAY: Color32 = Color32::from_rgb(0x55, 0x52, 0x4A);
/// Failures on [`PAPER`].
pub const RED: Color32 = Color32::from_rgb(0xB4, 0x23, 0x18);

/// The name of the font for titles and buttons.
const STRONG: &str = "strong";

/// What a surface says, which decides its colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Something needs a person.
    Loud,
    /// Everything goes on by itself.
    Calm,
    /// A card or a dialog on top of either.
    Paper,
}

impl Tone {
    /// Returns the tone of the surface that `ui` draws on.
    pub fn of(ui: &Ui) -> Self {
        match ui.visuals().panel_fill {
            YELLOW => Self::Loud,
            PAPER => Self::Paper,
            _ => Self::Calm,
        }
    }

    /// Returns the background.
    pub fn fill(self) -> Color32 {
        match self {
            Self::Loud => YELLOW,
            Self::Calm => BLUE,
            Self::Paper => PAPER,
        }
    }

    /// Returns the color of text.
    pub fn text(self) -> Color32 {
        match self {
            Self::Calm => PAPER,
            Self::Loud | Self::Paper => INK,
        }
    }

    /// Returns the color of secondary text.
    pub fn weak(self) -> Color32 {
        match self {
            Self::Calm => Color32::from_rgb(0xDA, 0xE3, 0xFB),
            Self::Loud => Color32::from_rgb(0x46, 0x3C, 0x10),
            Self::Paper => GRAY,
        }
    }

    /// Returns the colors of lines between rows.
    pub fn line(self) -> Color32 {
        match self {
            Self::Calm => LINE,
            Self::Loud => Color32::from_rgb(0xB0, 0x8E, 0x0A),
            Self::Paper => Color32::from_rgb(0xD5, 0xD2, 0xC8),
        }
    }

    /// Returns the fill and the text color of the main action.
    fn action(self) -> (Color32, Color32) {
        match self {
            Self::Calm => (YELLOW, INK),
            Self::Loud | Self::Paper => (INK, PAPER),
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
        // Hints stand in white fields on every page.
        visuals.weak_text_color = Some(GRAY);
        visuals.extreme_bg_color = PAPER;
        visuals.window_fill = DEEP;
        visuals.window_stroke = Stroke::new(1.0, LINE);
        visuals.selection.bg_fill = Color32::from_rgb(0x5B, 0x7D, 0xE0);
        visuals.selection.stroke = Stroke::new(2.0, self.text());
        let widgets = &mut visuals.widgets;
        widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.line());
        widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text());
        for (state, outline) in [
            (&mut widgets.inactive, 1.0),
            (&mut widgets.hovered, 2.0),
            (&mut widgets.active, 2.0),
            (&mut widgets.open, 2.0),
        ] {
            state.bg_fill = PAPER;
            state.weak_bg_fill = PAPER;
            state.fg_stroke = Stroke::new(2.0, INK);
            // Fields on paper would have no edge without it.
            let color = if self == Self::Calm { PAPER } else { INK };
            state.bg_stroke = Stroke::new(outline, color);
            state.corner_radius = CornerRadius::same(8);
            state.expansion = 0.0;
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

/// Returns the frame of a white card.
pub fn card() -> Frame {
    Frame::new()
        .fill(PAPER)
        .inner_margin(Margin::symmetric(22, 18))
        .corner_radius(CornerRadius::same(14))
}

/// Draws `contents` on a white card that is as wide as there is room.
pub fn on_card<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let card = card().show(ui, |ui| {
        Tone::Paper.apply(ui);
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

/// Draws the button of the main action.
pub fn action(ui: &mut Ui, text: &str) -> Response {
    let (fill, color) = Tone::of(ui).action();
    let text = strong(text, 18.0).color(color);
    ui.add(big(Button::new(text)).fill(fill).stroke(Stroke::NONE))
}

/// Draws the button of another action.
pub fn outline(ui: &mut Ui, text: &str) -> Response {
    let color = Tone::of(ui).text();
    let button = big(Button::new(strong(text, 18.0).color(color)));
    ui.add(
        button
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(2.0, color)),
    )
}

/// Returns `button` in the size of the main actions.
fn big(button: Button<'_>) -> Button<'_> {
    button.min_size(vec2(90.0, 50.0)).corner_radius(10)
}

/// Draws an action that looks like an underlined word.
pub fn link(ui: &mut Ui, text: &str) -> Response {
    let color = Tone::of(ui).text();
    let text = strong(text, 16.0).color(color).underline();
    ui.add(Button::new(text).frame(false))
}

/// Draws one of several choices next to each other or below each other, and returns true if it was
/// clicked.
pub fn option(ui: &mut Ui, title: &str, hint: &str, chosen: bool) -> bool {
    let tone = Tone::of(ui);
    let (fill, text, edge) = if chosen {
        (PAPER, INK, PAPER)
    } else {
        (Color32::TRANSPARENT, tone.text(), tone.line())
    };
    let frame = Frame::new()
        .fill(fill)
        .stroke(Stroke::new(2.0, edge))
        .inner_margin(Margin::symmetric(18, 12))
        .corner_radius(CornerRadius::same(12));
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(strong(title, 18.0).color(text));
        ui.add(Label::new(RichText::new(hint).size(15.0).color(text)).wrap());
    });
    clickable(ui, &shown.response, title, chosen)
}

/// Makes a drawn `area` a button called `name`, and returns true if it was clicked.
pub fn clickable(ui: &Ui, area: &Response, name: &str, chosen: bool) -> bool {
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
        ui.painter().rect_stroke(area.rect, 12.0, edge, outside);
    }
    response.clicked()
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
    let mut value = value;
    let changed = ui.checkbox(&mut value, strong(title, 17.0)).changed();
    if !hint.is_empty() {
        note(ui, hint);
    }
    ui.add_space(8.0);
    changed.then_some(value)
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

/// Adds the font of the window, with the ones of Windows for letters that it lacks.
fn install_fonts(context: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let inside = fonts.families[&FontFamily::Proportional].clone();
    let folder = std::env::var_os("WINDIR").map_or_else(PathBuf::new, PathBuf::from);
    for (family, weight, file) in [
        (FontFamily::Proportional, 400.0, "segoeui.ttf"),
        (FontFamily::Name(STRONG.into()), 600.0, "seguisb.ttf"),
    ] {
        let name = format!("Instrument Sans {weight}");
        let tweak = FontTweak {
            coords: VariationCoords::new([(b"wght", weight)]),
            ..FontTweak::default()
        };
        let data = FontData::from_static(FONT).tweak(tweak);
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
        style.spacing.item_spacing = vec2(12.0, 8.0);
        style.spacing.button_padding = vec2(16.0, 7.0);
        style.spacing.icon_width = 22.0;
        style.spacing.icon_width_inner = 12.0;
        style.spacing.interact_size.y = 32.0;
        Tone::Calm.color(&mut style.visuals);
    });
}
