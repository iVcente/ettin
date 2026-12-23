//! The colors and spacing of the dashboard, shared in spirit with Interlace.
//!
//! Every color has a named role here. No other module spells one out.

use crate::model::TaskStatus;
use egui::{Color32, CornerRadius, FontId, Frame, Margin, Stroke, TextStyle, vec2};

/// The window background.
pub const BACKGROUND: Color32 = Color32::from_rgb(0x0E, 0x11, 0x17);
/// The fill of panels.
pub const PANEL: Color32 = Color32::from_rgb(0x14, 0x19, 0x24);
/// The fill of raised surfaces, such as cards and dialogs.
pub const CARD: Color32 = Color32::from_rgb(0x1A, 0x20, 0x30);
/// The fill of code and output.
pub const FIELD: Color32 = Color32::from_rgb(0x0A, 0x0D, 0x13);
/// Borders and dividers.
pub const LINE: Color32 = Color32::from_rgb(0x27, 0x30, 0x47);
/// The fill of buttons.
pub const BUTTON: Color32 = Color32::from_rgb(0x1D, 0x25, 0x36);
/// The fill of selected rows.
pub const SELECTED: Color32 = Color32::from_rgb(0x17, 0x38, 0x68);
/// Ordinary text.
pub const TEXT: Color32 = Color32::from_rgb(0xEE, 0xF2, 0xF8);
/// Labels and secondary text.
pub const WEAK: Color32 = Color32::from_rgb(0x9A, 0xA5, 0xBA);
/// The main action, and work that is active.
pub const ACCENT: Color32 = Color32::from_rgb(0x4C, 0x9B, 0xFF);
/// Text on [`ACCENT`].
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x06, 0x10, 0x1F);
/// Finished work.
pub const SUCCESS: Color32 = Color32::from_rgb(0x3C, 0xCB, 0x7F);
/// Something that a person should look at.
pub const WARNING: Color32 = Color32::from_rgb(0xF2, 0xB4, 0x41);
/// Failures.
pub const ERROR: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x6B);

/// Returns the color of a task status. The word always stands next to it.
pub fn status_color(status: TaskStatus) -> Color32 {
    match status {
        TaskStatus::Pending => WEAK,
        TaskStatus::Active => ACCENT,
        TaskStatus::Done => SUCCESS,
        TaskStatus::Partial => WARNING,
        TaskStatus::Blocked => ERROR,
    }
}

/// Returns the frame of a panel.
pub fn panel() -> Frame {
    Frame::new().fill(PANEL).inner_margin(Margin::same(12))
}

/// Returns the frame of a dialog.
pub fn dialog() -> Frame {
    let frame = Frame::new().fill(PANEL).inner_margin(Margin::same(18));
    let border = Stroke::new(1.0, LINE);
    frame.corner_radius(CornerRadius::same(8)).stroke(border)
}

/// Returns the frame of a card inside a panel.
pub fn card() -> Frame {
    let frame = Frame::new().fill(CARD).inner_margin(Margin::same(10));
    frame.corner_radius(CornerRadius::same(6))
}

/// Returns the frame of code and output.
pub fn field() -> Frame {
    let frame = Frame::new().fill(FIELD).inner_margin(Margin::same(8));
    frame.corner_radius(CornerRadius::same(4))
}

/// Applies the look to `context`.
pub fn install(context: &egui::Context) {
    context.set_theme(egui::Theme::Dark);
    context.global_style_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Heading, FontId::proportional(19.0)),
            (TextStyle::Monospace, FontId::monospace(12.5)),
        ]
        .into();
        // Selectable text would swallow the clicks on table rows.
        style.interaction.selectable_labels = false;
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.button_padding = vec2(10.0, 5.0);
        let visuals = &mut style.visuals;
        visuals.panel_fill = BACKGROUND;
        visuals.window_fill = PANEL;
        visuals.window_stroke = Stroke::new(1.0, LINE);
        visuals.extreme_bg_color = FIELD;
        visuals.selection.bg_fill = SELECTED;
        visuals.selection.stroke = Stroke::new(1.0, TEXT);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        visuals.widgets.inactive.weak_bg_fill = BUTTON;
        visuals.widgets.inactive.bg_fill = BUTTON;
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    });
}
