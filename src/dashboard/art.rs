//! The giant with two heads. Claude is the orange one, Codex the blue one.

use egui::{Color32, ColorImage, Rect, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2};
use std::collections::BTreeMap;
use std::fmt;

/// What a head is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mood {
    /// It looks at the person.
    Awake,
    /// It looks at its work.
    Busy,
    /// It waits.
    Asleep,
    /// It asks something.
    Asking,
}

/// The width of a small head in pixels, for lists.
const SMALL: usize = 92;

/// The pictures of the heads.
const HEADS: [(bool, Mood, &[u8]); 8] = [
    (
        true,
        Mood::Awake,
        include_bytes!("../../assets/giant/claude-awake.png"),
    ),
    (
        true,
        Mood::Busy,
        include_bytes!("../../assets/giant/claude-busy.png"),
    ),
    (
        true,
        Mood::Asleep,
        include_bytes!("../../assets/giant/claude-asleep.png"),
    ),
    (
        true,
        Mood::Asking,
        include_bytes!("../../assets/giant/claude-asking.png"),
    ),
    (
        false,
        Mood::Awake,
        include_bytes!("../../assets/giant/codex-awake.png"),
    ),
    (
        false,
        Mood::Busy,
        include_bytes!("../../assets/giant/codex-busy.png"),
    ),
    (
        false,
        Mood::Asleep,
        include_bytes!("../../assets/giant/codex-asleep.png"),
    ),
    (
        false,
        Mood::Asking,
        include_bytes!("../../assets/giant/codex-asking.png"),
    ),
];

/// The picture of the shoulders below both heads.
const BODY: &[u8] = include_bytes!("../../assets/giant/body.png");

/// The size of the giant in the units of the drawing.
const GIANT: Vec2 = vec2(520.0, 330.0);

/// The size of a head in the same units.
const HEAD: Vec2 = vec2(184.0, 180.0);

/// The pictures, ready to be drawn.
pub struct Art {
    /// The heads, by whether they are Claude's and what they do: large and small.
    heads: BTreeMap<(bool, Mood), [TextureHandle; 2]>,
    /// The shoulders.
    body: Option<TextureHandle>,
}

impl fmt::Debug for Art {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Art").finish_non_exhaustive()
    }
}

/// Returns true if the provider called `name` gets the head of Claude.
pub fn is_claude(name: &str) -> bool {
    name.to_ascii_lowercase().contains("claude")
}

impl Art {
    /// Loads the pictures into `context`.
    pub fn new(context: &egui::Context) -> Self {
        let load = |name: String, bytes: &[u8]| {
            let icon = eframe::icon_data::from_png_bytes(bytes).ok()?;
            let size = [icon.width as usize, icon.height as usize];
            let image = ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
            let small = shrink(&image, (size[0] / SMALL).max(1));
            let linear = TextureOptions::LINEAR;
            Some([
                context.load_texture(name.clone(), image, linear),
                context.load_texture(format!("{name}-small"), small, linear),
            ])
        };
        let heads = HEADS.iter().filter_map(|(claude, mood, bytes)| {
            let pictures = load(format!("head-{claude}-{mood:?}"), bytes)?;
            Some(((*claude, *mood), pictures))
        });
        Self {
            heads: heads.collect(),
            body: load("giant".to_owned(), BODY).map(|[large, _]| large),
        }
    }

    /// Paints the head of `provider` into `rect`.
    pub fn paint_head(&self, ui: &Ui, provider: &str, mood: Mood, rect: Rect) {
        let Some([large, small]) = self.heads.get(&(is_claude(provider), mood)) else {
            return;
        };
        let pixels = rect.width() * ui.ctx().pixels_per_point();
        let picture = if pixels > SMALL as f32 { large } else { small };
        paint(ui, picture, rect);
    }

    /// Draws the head of `provider`, `width` wide.
    pub fn head(&self, ui: &mut Ui, provider: &str, mood: Mood, width: f32) {
        let size = HEAD * (width / HEAD.x);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        self.paint_head(ui, provider, mood, rect);
    }

    /// Paints the giant with its shoulders on the bottom right corner of `room`.
    pub fn giant(&self, ui: &Ui, claude: Mood, codex: Mood, room: Rect, width: f32) {
        let scale = width / GIANT.x;
        let corner = room.right_bottom() - GIANT * scale;
        if let Some(body) = &self.body {
            paint(ui, body, Rect::from_min_size(corner, GIANT * scale));
        }
        for (name, mood, left) in [("claude", claude, 84.0), ("codex", codex, 252.0)] {
            let place = corner + vec2(left, 0.0) * scale;
            self.paint_head(ui, name, mood, Rect::from_min_size(place, HEAD * scale));
        }
    }
}

/// Returns the height of the giant that is `width` wide.
pub fn giant_height(width: f32) -> f32 {
    width / GIANT.x * GIANT.y
}

/// Paints all of `picture` into `rect`.
fn paint(ui: &Ui, picture: &TextureHandle, rect: Rect) {
    let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    ui.painter()
        .image(picture.id(), rect, whole, Color32::WHITE);
}

/// Returns `image` with every square of `step` pixels averaged into one.
fn shrink(image: &ColorImage, step: usize) -> ColorImage {
    let [width, height] = image.resolution().map(|length| length / step);
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let mut sums = [0_usize; 4];
            for row in 0..step {
                for column in 0..step {
                    let pixel = image[(x * step + column, y * step + row)];
                    for (sum, value) in sums.iter_mut().zip(pixel.to_array()) {
                        *sum += usize::from(value);
                    }
                }
            }
            let [r, g, b, a] = sums.map(|sum| (sum / (step * step)) as u8);
            pixels.push(Color32::from_rgba_premultiplied(r, g, b, a));
        }
    }
    ColorImage::new([width, height], pixels)
}
