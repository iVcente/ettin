//! The giant with two heads. Claude is the orange one, Codex the blue one.
//!
//! Each picture was drawn as the SVG file next to it.

use egui::{Color32, ColorImage, Rect, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2};
use std::cell::RefCell;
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

/// The most sizes of pictures that are kept, which is more than one screen ever shows.
const KEPT: usize = 64;

/// Which picture it is: a head by whether it is Claude's and what it does, or the shoulders.
type Name = Option<(bool, Mood)>;

/// The pictures, ready to be drawn.
pub struct Art {
    /// The large pictures.
    large: BTreeMap<Name, ColorImage>,
    /// The pictures in the sizes that were drawn, by their width in pixels.
    ///
    /// Each one fits the pixels of the screen, because scaling while drawing would blur it.
    sizes: RefCell<BTreeMap<(Name, usize), TextureHandle>>,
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
    /// Reads the pictures.
    pub fn new() -> Self {
        let read = |bytes: &[u8]| {
            let icon = eframe::icon_data::from_png_bytes(bytes).ok()?;
            let size = [icon.width as usize, icon.height as usize];
            Some(ColorImage::from_rgba_unmultiplied(size, &icon.rgba))
        };
        let heads = HEADS
            .iter()
            .map(|(claude, mood, bytes)| (Some((*claude, *mood)), *bytes));
        let all = heads.chain([(None, BODY)]);
        Self {
            large: all
                .filter_map(|(name, bytes)| Some((name, read(bytes)?)))
                .collect(),
            sizes: RefCell::default(),
        }
    }

    /// Paints the picture called `name` into `rect`, moved to whole pixels.
    fn paint(&self, ui: &Ui, name: Name, rect: Rect) {
        let Some(large) = self.large.get(&name) else {
            return;
        };
        let scale = ui.ctx().pixels_per_point();
        let [width, height] = [rect.width(), rect.height()].map(|length| {
            // Lengths on the screen are small and never negative.
            (length * scale).round().max(1.0) as usize
        });
        let mut sizes = self.sizes.borrow_mut();
        if sizes.len() >= KEPT && !sizes.contains_key(&(name, width)) {
            sizes.clear();
        }
        let picture = sizes.entry((name, width)).or_insert_with(|| {
            let image = shrink(large, [width, height]);
            let name = format!("{name:?}-{width}");
            ui.ctx().load_texture(name, image, TextureOptions::LINEAR)
        });
        let corner = (rect.min * scale).round() / scale;
        let place = Rect::from_min_size(corner, vec2(width as f32, height as f32) / scale);
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter()
            .image(picture.id(), place, whole, Color32::WHITE);
    }

    /// Paints the head of `provider` into `rect`.
    pub fn paint_head(&self, ui: &Ui, provider: &str, mood: Mood, rect: Rect) {
        self.paint(ui, Some((is_claude(provider), mood)), rect);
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
        self.paint(ui, None, Rect::from_min_size(corner, GIANT * scale));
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

/// Returns `image` in the given `size`, where each pixel is the average of what it covers.
fn shrink(image: &ColorImage, size: [usize; 2]) -> ColorImage {
    let [columns, rows] = [0, 1].map(|axis| {
        let (from, to) = (image.resolution()[axis], size[axis]);
        let ranges = (0..to).map(|index| {
            let start = index * from / to;
            start..((index + 1) * from / to).max(start + 1)
        });
        ranges.collect::<Vec<_>>()
    });
    let mut pixels = Vec::with_capacity(size[0] * size[1]);
    for row in &rows {
        for column in &columns {
            let mut sums = [0_usize; 4];
            for y in row.clone() {
                for x in column.clone() {
                    for (sum, value) in sums.iter_mut().zip(image[(x, y)].to_array()) {
                        *sum += usize::from(value);
                    }
                }
            }
            let [r, g, b, a] = sums.map(|sum| (sum / (row.len() * column.len())) as u8);
            pixels.push(Color32::from_rgba_premultiplied(r, g, b, a));
        }
    }
    ColorImage::new(size, pixels)
}
