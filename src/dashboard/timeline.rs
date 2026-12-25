//! The timeline: one lane per agent, one clip per handoff, in the order in which they start.
//!
//! It shows an order and not a scale, since nobody knows how long an agent will take. Handoffs that run
//! at the same time stand below each other.

use super::needs::Need;
use super::project::{color_of, step_of};
use super::{Command, Dashboard, Mood, View, current_task, duration, moment, name_of, theme};
use crate::engine::Arrangement;
use crate::ipc::Request;
use crate::model::TaskStatus;
use egui::{
    Align2, CentralPanel, Color32, CornerRadius, CursorIcon, Frame, Label, Margin, Pos2, Rect,
    ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use jiff::Timestamp;
use theme::Tone;

/// The size of a clip.
const CLIP: egui::Vec2 = vec2(188.0, 104.0);
/// The room between two clips.
const GAP: f32 = 16.0;
/// The extra room for the line of a time.
const MARK: f32 = 18.0;
/// The height of a lane with one row.
const LANE: f32 = 140.0;
/// The height that every further row adds to a lane.
const ROW: f32 = CLIP.y + 12.0;
/// The height above the lanes, for the times.
const TOP: f32 = 40.0;
/// The width of the heads on the left.
const HEADS: f32 = 128.0;

/// The handoff in the form while a person picks what comes before it.
#[derive(Debug, Clone)]
pub(super) struct Extra {
    /// The run that is changed, or `None` for a new one.
    pub run: Option<String>,
    /// Its name.
    pub title: String,
    /// Who does it.
    pub provider: String,
    /// The runs that were picked.
    pub after: Vec<String>,
    /// Whether it runs next to others.
    pub parallel: bool,
}

/// What a person did on the timeline.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Click {
    /// A clip was clicked.
    Clip(String),
    /// A clip was dragged to a lane and a place in it.
    Drop(String, String, Arrangement),
}

/// A clip on the timeline.
#[derive(Debug, Clone, Default)]
struct Item {
    /// The run. Empty for a handoff that is still in the form.
    run: String,
    /// Its name.
    title: String,
    /// What it waits for or how far it is.
    text: String,
    /// The index of its lane.
    lane: usize,
    /// Whether work on it was started, so that its place is fixed.
    started: bool,
    /// Whether an agent works on it.
    active: bool,
    /// Whether it runs next to others.
    parallel: bool,
    /// Whether a person has to say yes first.
    asks: bool,
    /// The runs that come first.
    after: Vec<String>,
    /// The time before which it doesn't start, if that is still ahead.
    start_at: Option<Timestamp>,
    /// The run whose work it checks.
    checks: Option<String>,
}

/// Where everything is on the timeline, counted in clips from the left.
#[derive(Debug, Default, PartialEq, Eq)]
struct Places {
    /// The column of every item.
    columns: Vec<usize>,
    /// The row of every item inside its lane.
    rows: Vec<usize>,
    /// How many rows every lane has.
    heights: Vec<usize>,
    /// The first column of what hasn't started.
    now: usize,
    /// The first column after each time.
    times: Vec<(usize, Timestamp)>,
}

impl Places {
    /// Puts the item at `index` into the first free row of `column` in `lane`.
    fn put(&mut self, items: &[Item], index: usize, column: usize, placed: &mut Vec<usize>) {
        let lane = items[index].lane;
        let above = |other: &&usize| items[**other].lane == lane && self.columns[**other] == column;
        // Rows of one column are filled from the top without gaps.
        let row = placed.iter().filter(above).count();
        self.columns[index] = column;
        self.rows[index] = row;
        self.heights[lane] = self.heights[lane].max(row + 1);
        placed.push(index);
    }

    /// Returns the upper edge of `lane` below the times, or the lower edge of the last one.
    fn top(&self, lane: usize) -> f32 {
        let above = self.heights.iter().take(lane);
        above.map(|rows| LANE + ROW * (rows - 1) as f32).sum()
    }

    /// Returns the left edge of `column`.
    fn left(&self, column: usize) -> f32 {
        let times = self.times.iter().filter(|(first, _)| *first <= column);
        let lines = times.count() + usize::from(self.now <= column);
        column as f32 * (CLIP.x + GAP) + lines as f32 * MARK + GAP
    }

    /// Returns where the line in front of `column` is.
    fn line(&self, column: usize) -> f32 {
        self.left(column) - MARK
    }
}

/// Returns the latest of the times that `item` and everything before it wait for.
fn waits_until(items: &[Item], item: &Item, depth: usize) -> Option<Timestamp> {
    let earlier = items.iter().filter(|other| item.after.contains(&other.run));
    // The scheduler refuses circles, but a form can hold one for a moment.
    let inner = earlier.filter_map(|other| {
        let deeper = depth.checked_sub(1)?;
        waits_until(items, other, deeper)
    });
    inner.chain(item.start_at).max()
}

/// Finds a column for each of `items`, which are in the order of the queue.
fn arrange(items: &[Item], lanes: usize) -> Places {
    let mut places = Places {
        columns: vec![0; items.len()],
        rows: vec![0; items.len()],
        heights: vec![1; lanes],
        ..Places::default()
    };
    let mut placed = Vec::new();
    // What an agent works on right now shares the last column before the line.
    let started = |lane| {
        let own = |item: &&Item| item.started && item.lane == lane;
        let own = items.iter().filter(own);
        let (active, rest): (Vec<_>, Vec<_>) = own.partition(|item| item.active);
        rest.len() + usize::from(!active.is_empty())
    };
    places.now = (0..lanes).map(started).max().unwrap_or(0);
    let mut free = vec![places.now; lanes];
    let mut used: Vec<usize> = (0..lanes).map(|lane| places.now - started(lane)).collect();
    // The first column for those that don't wait for the ones before them.
    let mut soonest = places.now;
    let mut open: Vec<(Option<Timestamp>, usize)> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if item.started && item.active {
            places.put(items, index, places.now - 1, &mut placed);
        } else if item.started {
            places.put(items, index, used[item.lane], &mut placed);
            used[item.lane] += 1;
        } else {
            open.push((waits_until(items, item, items.len()), index));
        }
    }
    // The order of the queue stays within each time.
    open.sort_by_key(|(time, _)| *time);
    let mut last_time = None;
    while !open.is_empty() {
        let waits = |item: &Item| {
            let mut others = open.iter().map(|(_, other)| &items[*other]);
            others.any(|other| item.after.contains(&other.run))
        };
        let ready = open.iter().position(|(_, index)| !waits(&items[*index]));
        let (time, index) = open.remove(ready.unwrap_or(0));
        let item = &items[index];
        if let Some(time) = time.filter(|_| time > last_time) {
            // There is always room before a time, so that a clip can be dragged there.
            let ends = placed.iter().map(|other| places.columns[*other] + 1);
            let first = ends.max().unwrap_or(0).max(places.now + 1);
            free.fill(first);
            soonest = first;
            places.times.push((first, time));
            last_time = Some(time);
        }
        let earlier = items.iter().zip(&places.columns);
        let earlier = earlier.filter(|(other, _)| item.after.contains(&other.run));
        let after = earlier.map(|(_, column)| column + 1).max().unwrap_or(0);
        if item.parallel {
            places.put(items, index, soonest.max(after), &mut placed);
            continue;
        }
        let column = free[item.lane].max(after);
        places.put(items, index, column, &mut placed);
        free[item.lane] = column + 1;
    }
    places
}

/// Returns the place that `moved` gets when its middle is dropped at `x` in `lane`.
fn dropped(items: &[Item], places: &Places, moved: usize, lane: usize, x: f32) -> Arrangement {
    let item = &items[moved];
    let before = |index: usize| places.left(places.columns[index]) + CLIP.x / 2.0 < x;
    let mut order: Vec<(usize, &String)> = Vec::new();
    for (index, other) in items.iter().enumerate() {
        if other.lane == lane && index != moved && !other.started {
            order.push((places.columns[index], &other.run));
        }
    }
    order.sort_by_key(|(column, _)| *column);
    let mut order: Vec<String> = order.into_iter().map(|(_, run)| run.clone()).collect();
    let place = items.iter().enumerate().filter(|(index, other)| {
        other.lane == lane && *index != moved && !other.started && before(*index)
    });
    order.insert(place.count(), item.run.clone());
    let times = places.times.iter().rev();
    let mut times = times.filter(|(column, _)| places.line(*column) <= x);
    let known = |id: &&String| {
        let position = items.iter().position(|other| other.run == **id);
        position.is_none_or(|index| items[index].started || before(index))
    };
    let after: Vec<String> = item.after.iter().filter(known).cloned().collect();
    Arrangement {
        start_at: times.next().map(|(_, time)| *time),
        checks: item.checks.clone().filter(|id| after.contains(id)),
        after,
        order,
    }
}

impl Dashboard {
    /// Draws the page with the timeline of `project`.
    pub(super) fn show_timeline_page(
        &mut self,
        ui: &mut Ui,
        project: &str,
        needs: &[Need],
        now: Timestamp,
    ) {
        let panel = CentralPanel::default().frame(Frame::new().fill(theme::VIOLET));
        panel.show(ui, |ui| {
            Tone::Calm.apply(ui);
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let top = Margin {
                    bottom: 8,
                    ..Margin::symmetric(44, 32)
                };
                Frame::new().inner_margin(top).show(ui, |ui| {
                    self.show_header(ui, project, View::Timeline, needs)
                });
                match self.show_lanes(ui, project, None, now) {
                    Some(Click::Clip(id)) => {
                        let open = self.selected.as_ref() == Some(&id);
                        self.selected = (!open).then_some(id);
                    }
                    Some(Click::Drop(id, provider, place)) => self.move_clip(id, provider, place),
                    None => {}
                }
                let below = Frame::new().inner_margin(Margin::symmetric(44, 20));
                below.show(ui, |ui| match self.selected.clone() {
                    Some(id) => self.show_clip_card(ui, &id, now),
                    None => {
                        for text in [
                            "Drag a handoff left or right to change the order.",
                            "Drag it to the other lane to change who does it.",
                            "Drag it past a time to make it wait until then.",
                        ] {
                            ui.label(theme::strong(text, 18.0));
                        }
                    }
                });
            });
        });
    }

    /// Sends the new place of the run called `id`.
    fn move_clip(&mut self, id: String, provider: String, place: Arrangement) {
        let mut requests = Vec::new();
        let task = self.state.runs.get(&id).and_then(current_task);
        if let Some(task) = task.filter(|task| task.spec.provider != provider) {
            requests.push(Request::HandOver {
                run: id.clone(),
                task: task.spec.id.clone(),
                provider,
            });
            self.choices.remove(&id);
        }
        requests.push(Request::Arrange { run: id, place });
        self.command(Command::Change(requests));
    }

    /// Draws the card about the selected clip.
    fn show_clip_card(&mut self, ui: &mut Ui, id: &str, now: Timestamp) {
        let run = self.state.runs.get(id).filter(|run| !run.is_over());
        let Some(run) = run.cloned() else {
            self.selected = None;
            return;
        };
        let online = self.is_online();
        ui.set_max_width(620.0);
        theme::on_card(ui, |ui| {
            theme::title(ui, &run.title, 24.0);
            if let Some(task) = current_task(&run) {
                let brief: String = task.spec.brief.trim().chars().take(220).collect();
                let dots = if brief.len() < task.spec.brief.trim().len() {
                    "..."
                } else {
                    ""
                };
                ui.add(Label::new(format!("{brief}{dots}")).wrap());
                let (text, named) = if task.status == TaskStatus::Pending {
                    (self.why(&run, task, now), self.waits_for(&run, task, now))
                } else {
                    (task.outcome.clone(), None)
                };
                self.note_mentions(ui, &text, named.as_slice());
            }
            ui.horizontal_wrapped(|ui| {
                self.offer_check(ui, &run);
                if run.has_started() {
                    if theme::link(ui, "See more").clicked() {
                        self.open_handoff(id);
                    }
                    return;
                }
                if !online {
                    return;
                }
                self.offer_start(ui, &run, now);
                if theme::link(ui, "Change").clicked() {
                    self.edit(&run);
                }
                let waits = !run.after.is_empty() || run.start_at.is_some_and(|at| at > now);
                if waits && theme::link(ui, "Start it now").clicked() {
                    self.send(Request::Arrange {
                        run: run.id.clone(),
                        place: Arrangement::default(),
                    });
                }
                if theme::link(ui, "Remove").clicked() {
                    self.cancelling = Some(run.id.clone());
                }
            });
        });
    }

    /// Returns the clips of `project` with the handoff of the form, if there is one.
    fn items(
        &self,
        project: &str,
        lanes: &[String],
        extra: Option<&Extra>,
        now: Timestamp,
    ) -> Vec<Item> {
        let lane_of = |provider: &str| {
            let found = lanes.iter().position(|lane| lane == provider);
            found.unwrap_or_default()
        };
        let mut items = Vec::new();
        for run in self
            .runs_of(project)
            .into_iter()
            .filter(|run| !run.is_over())
        {
            let Some(task) = current_task(run) else {
                continue;
            };
            let active = task.status == TaskStatus::Active;
            let text = match task.status {
                TaskStatus::Active => {
                    let attempts = self.attempts(&run.id, &task.spec.id);
                    let time = attempts.last().map(|attempt| duration(attempt, now));
                    format!("{} in", time.unwrap_or_default())
                }
                TaskStatus::Partial | TaskStatus::Blocked => "Needs you".to_owned(),
                TaskStatus::Pending | TaskStatus::Done => self.why(run, task, now),
            };
            let checks = task
                .spec
                .reviews
                .as_ref()
                .and_then(|name| name.split_once('/'));
            items.push(Item {
                run: run.id.clone(),
                title: run.title.clone(),
                text: text + &step_of(run, task),
                lane: lane_of(&task.spec.provider),
                started: run.has_started(),
                active,
                parallel: run.parallel,
                asks: run.approved_at.is_none(),
                after: run.after.clone(),
                start_at: run.start_at.filter(|at| *at > now),
                checks: checks.map(|(id, _)| id.to_owned()),
            });
        }
        if let Some(extra) = extra {
            let own = Item {
                run: extra.run.clone().unwrap_or_default(),
                title: extra.title.clone(),
                text: "This one".to_owned(),
                lane: lane_of(&extra.provider),
                after: extra.after.clone(),
                parallel: extra.parallel,
                ..Item::default()
            };
            match items
                .iter_mut()
                .find(|item| Some(&item.run) == extra.run.as_ref())
            {
                Some(item) => *item = own,
                None => items.push(own),
            }
        }
        items
    }

    /// Returns the providers that get a lane.
    fn lanes(&self, project: &str) -> Vec<String> {
        let mut lanes = self.options.providers.clone();
        for run in self
            .runs_of(project)
            .into_iter()
            .filter(|run| !run.is_over())
        {
            for task in &run.tasks {
                if !lanes.contains(&task.spec.provider) {
                    lanes.push(task.spec.provider.clone());
                }
            }
        }
        lanes
    }

    /// Draws the lanes. With an `extra` handoff clips can be picked, otherwise they can be moved.
    pub(super) fn show_lanes(
        &mut self,
        ui: &mut Ui,
        project: &str,
        extra: Option<&Extra>,
        now: Timestamp,
    ) -> Option<Click> {
        let lanes = self.lanes(project);
        let items = self.items(project, &lanes, extra, now);
        let places = arrange(&items, lanes.len());
        let height = TOP + places.top(lanes.len());
        let full = vec2(ui.available_width(), height);
        let (all, _) = ui.allocate_exact_size(full, Sense::hover());
        ui.painter().rect_filled(all, 0.0, theme::DEEP);
        for (index, lane) in lanes.iter().enumerate() {
            let top = all.top() + TOP + places.top(index);
            let line = Stroke::new(1.0, theme::LINE.gamma_multiply(0.6));
            ui.painter().hline(all.x_range(), top, line);
            let own = |item: &&Item| item.lane == index && item.active;
            let busy = items.iter().any(|item| own(&item));
            let mood = if busy { Mood::Busy } else { Mood::Asleep };
            let head = Rect::from_min_size(pos2(all.left() + 28.0, top + 20.0), vec2(74.0, 72.4));
            self.art.paint_head(ui, lane, mood, head);
            ui.painter().text(
                pos2(head.center().x, head.bottom() + 6.0),
                Align2::CENTER_TOP,
                name_of(lane),
                theme::strong_font(17.0),
                theme::PAPER,
            );
        }
        let columns = places.columns.iter().max().map_or(1, |last| last + 1);
        let width = places.left(columns.max(places.now + 1)) + GAP;
        let inside = Rect::from_min_max(pos2(all.left() + HEADS, all.top()), all.max);
        let builder = UiBuilder::new().max_rect(inside);
        ui.scope_builder(builder, |ui| {
            let area = ScrollArea::horizontal()
                .id_salt("lanes")
                .auto_shrink(false)
                // Finished handoffs are on the left, and the newest ones matter most.
                .stick_to_right(extra.is_some())
                // Dragging moves clips, so the wheel and the bar have to do for scrolling.
                .scroll_source(egui::containers::scroll_area::ScrollSource {
                    drag: egui::containers::scroll_area::DragScroll::Never,
                    ..Default::default()
                });
            area.show(ui, |ui| {
                let size = vec2(width.max(inside.width()), height);
                let (area, _) = ui.allocate_exact_size(size, Sense::hover());
                paint_times(ui, &places, area, now);
                self.show_clips(ui, &items, &places, &lanes, area, extra)
            })
            .inner
        })
        .inner
    }

    /// Draws the clips into `area` and returns what a person did with them.
    fn show_clips(
        &self,
        ui: &mut Ui,
        items: &[Item],
        places: &Places,
        lanes: &[String],
        area: Rect,
        extra: Option<&Extra>,
    ) -> Option<Click> {
        let rects: Vec<Rect> = items
            .iter()
            .zip(places.columns.iter().zip(&places.rows))
            .map(|(item, (column, row))| {
                let lane = area.top() + TOP + places.top(item.lane);
                let top = lane + (LANE - CLIP.y) / 2.0 + ROW * *row as f32;
                let left = area.left() + places.left(*column);
                Rect::from_min_size(pos2(left, top), CLIP)
            })
            .collect();
        paint_arrows(ui, items, &rects);
        let mut click = None;
        let mut lifted = None;
        for (index, (item, rect)) in items.iter().zip(&rects).enumerate() {
            let own = extra.is_some_and(|extra| extra.run.as_deref().unwrap_or("") == item.run);
            let fixed = extra.is_some() || item.started || !self.is_online();
            let sense = match (own, fixed) {
                (true, _) => Sense::hover(),
                (_, true) => Sense::click(),
                _ => Sense::click_and_drag(),
            };
            let picked = extra.is_some_and(|extra| extra.after.contains(&item.run));
            let chosen = picked || (extra.is_none() && self.selected.as_ref() == Some(&item.run));
            let response = ui.interact(*rect, ui.scope_id().with(("clip", &item.run)), sense);
            response.widget_info(|| {
                let role = egui::Role::Button;
                egui::WidgetInfo::selected(role, !own, chosen, &item.title)
            });
            let look = Look {
                color: color_of(&lanes[item.lane]),
                own,
                picked,
                chosen: chosen || response.has_focus(),
                hovered: !own && response.hovered(),
            };
            if response.clicked() {
                click = Some(Click::Clip(item.run.clone()));
            }
            // Letting go clears where the pointer was pressed, so the way is remembered.
            let way = response.id.with("way");
            if response.dragged() {
                let moved = response.total_drag_delta().unwrap_or_default();
                ui.data_mut(|data| data.insert_temp(way, moved));
            }
            let moved = (response.dragged() || response.drag_stopped())
                .then(|| ui.data(|data| data.get_temp::<egui::Vec2>(way)))
                .flatten();
            match moved {
                Some(moved) => {
                    let shifted = rect.translate(moved);
                    if response.drag_stopped() {
                        click = drop_clip(items, places, lanes, index, area, shifted.center());
                    }
                    lifted = Some((item, shifted, look));
                }
                None => {
                    let cursor = if fixed {
                        CursorIcon::PointingHand
                    } else {
                        CursorIcon::Grab
                    };
                    if !own {
                        response.on_hover_cursor(cursor);
                    }
                    paint_clip(ui, item, *rect, &look);
                }
            }
        }
        // The clip in the hand is above all others.
        if let Some((item, rect, look)) = lifted {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            paint_clip(ui, item, rect, &look);
        }
        click
    }
}

/// Returns what it means to let go of the clip at `index` with its middle at `at`.
fn drop_clip(
    items: &[Item],
    places: &Places,
    lanes: &[String],
    index: usize,
    area: Rect,
    at: Pos2,
) -> Option<Click> {
    let y = at.y - area.top() - TOP;
    let below = (1..lanes.len()).filter(|lane| places.top(*lane) <= y);
    let lane = below.count();
    let place = dropped(items, places, index, lane, at.x - area.left());
    Some(Click::Drop(
        items[index].run.clone(),
        lanes[lane].clone(),
        place,
    ))
}

/// How a clip looks.
#[derive(Debug, Clone, Copy)]
struct Look {
    /// The color of its agent.
    color: Color32,
    /// Whether it is the handoff in the form.
    own: bool,
    /// Whether it was picked to come first.
    picked: bool,
    /// Whether it stands out.
    chosen: bool,
    /// Whether the pointer is on it.
    hovered: bool,
}

/// Paints one clip into `rect`.
fn paint_clip(ui: &Ui, item: &Item, rect: Rect, look: &Look) {
    let painter = ui.painter();
    let round = CornerRadius::same(12);
    let (fill, edge, color) = match (look.own, look.picked, item.started) {
        (true, ..) => (theme::DEEP, theme::YELLOW, theme::PAPER),
        (_, true, _) => (theme::YELLOW, theme::YELLOW, theme::INK),
        (_, _, true) => (look.color, look.color, theme::INK),
        _ if item.asks => (theme::PAPER, theme::YELLOW, theme::INK),
        _ => (theme::PAPER, look.color, theme::INK),
    };
    painter.rect(
        rect,
        round,
        fill,
        Stroke::new(3.0, edge),
        StrokeKind::Inside,
    );
    if look.chosen && !look.picked {
        let ring = Stroke::new(4.0, theme::YELLOW);
        painter.rect_stroke(rect.expand(3.0), 15.0, ring, StrokeKind::Outside);
    }
    if look.hovered {
        painter.rect_filled(rect, round, color.gamma_multiply(0.1));
    }
    let room = rect.shrink2(vec2(14.0, 11.0));
    let text = |text: &str, font, rows| {
        let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, room.width());
        job.wrap.max_rows = rows;
        painter.layout_job(job)
    };
    painter.galley(
        room.min,
        text(&item.title, theme::strong_font(17.0), 2),
        color,
    );
    let below = text(&item.text, egui::FontId::proportional(14.0), 2);
    let place = pos2(room.left(), room.bottom() - below.size().y);
    painter.galley(place, below, color);
}

/// Paints the lines for now and for every time that something waits for.
fn paint_times(ui: &Ui, places: &Places, area: Rect, now: Timestamp) {
    let line = |column: usize, text: String, fill: Color32| {
        let painter = ui.painter();
        let x = area.left() + places.line(column);
        let color = Stroke::new(3.0, fill);
        painter.vline(x, area.top() + 6.0..=area.bottom(), color);
        let galley = painter.layout_no_wrap(text, theme::strong_font(15.0), theme::INK);
        let size = galley.size() + vec2(22.0, 6.0);
        let flag = Rect::from_min_size(pos2(x, area.top() + 6.0), size);
        let round = CornerRadius {
            ne: 8,
            se: 8,
            ..CornerRadius::ZERO
        };
        painter.rect_filled(flag, round, fill);
        painter.galley(flag.min + vec2(11.0, 3.0), galley, theme::INK);
    };
    line(places.now, "Now".to_owned(), theme::PAPER);
    for (column, time) in &places.times {
        line(*column, moment(*time, now), theme::LILAC);
    }
}

/// Paints an arrow into every clip that waits for one in another lane.
fn paint_arrows(ui: &Ui, items: &[Item], rects: &[Rect]) {
    for (item, rect) in items.iter().zip(rects) {
        for (other, from) in items.iter().zip(rects) {
            if other.lane == item.lane || !item.after.contains(&other.run) {
                continue;
            }
            let down = from.top() < rect.top();
            let room = LANE - CLIP.y;
            let x = rect.left() + 22.0;
            let (start, end, turn) = if down {
                (from.bottom(), rect.top() - 3.0, rect.top() - room * 0.6)
            } else {
                (from.top(), rect.bottom() + 3.0, rect.bottom() + room * 0.6)
            };
            let back = if down { -8.0 } else { 8.0 };
            let stroke = Stroke::new(3.0, theme::PAPER);
            let tip = pos2(x, end);
            let side = from.right() - 22.0;
            let line = vec![pos2(side, start), pos2(side, turn), pos2(x, turn), tip];
            ui.painter().add(Shape::line(line, stroke));
            let head = vec![tip + vec2(-7.0, back), tip, tip + vec2(7.0, back)];
            ui.painter().add(Shape::line(head, stroke));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a clip of `run` in `lane` that waits for the runs in `after`.
    fn item(run: &str, lane: usize, after: &[&str]) -> Item {
        Item {
            run: run.to_owned(),
            lane,
            after: after.iter().map(ToString::to_string).collect(),
            ..Item::default()
        }
    }

    /// Checks that clips stand after what they wait for, and behind the time they wait for.
    #[test]
    fn clips_follow_what_they_wait_for() {
        let night: Timestamp = "2026-12-24T23:00:00Z".parse().unwrap();
        let mut late = item("late", 1, &[]);
        late.start_at = Some(night);
        let mut works = item("works", 0, &[]);
        works.started = true;
        let items = [
            late,
            works,
            item("last", 0, &["late"]),
            item("check", 1, &["works"]),
            item("next", 0, &["check"]),
        ];
        let places = arrange(&items, 2);
        assert_eq!(places.now, 1);
        assert_eq!(places.columns, [3, 0, 4, 1, 2]);
        assert_eq!(places.times, [(3, night)]);
    }

    /// Checks what letting go of a clip means for its order, its time and what it waits for.
    #[test]
    fn dropping_changes_the_place() {
        let night: Timestamp = "2026-12-24T23:00:00Z".parse().unwrap();
        let mut late = item("late", 1, &[]);
        late.start_at = Some(night);
        let mut check = item("check", 0, &["b"]);
        check.checks = Some("b".to_owned());
        let items = [item("a", 0, &[]), item("b", 0, &[]), check, late];
        let places = arrange(&items, 2);
        assert_eq!(places.columns, [0, 1, 2, 3]);

        // Before everything, it can't wait for anything any more.
        let first = dropped(&items, &places, 2, 0, 0.0);
        assert_eq!(first.order, ["check", "a", "b"]);
        assert!(first.after.is_empty() && first.checks.is_none() && first.start_at.is_none());

        let end = places.left(3) + CLIP.x;
        let last = dropped(&items, &places, 0, 1, end);
        assert_eq!(last.order, ["late", "a"]);
        assert_eq!(last.start_at, Some(night));

        let same = dropped(&items, &places, 2, 0, places.left(2) + CLIP.x / 2.0);
        assert_eq!(same.after, ["b"]);
        assert_eq!(same.checks.as_deref(), Some("b"));
    }

    /// Checks that a clip can be dragged in front of the only time.
    #[test]
    fn times_leave_room_before_them() {
        let mut late = item("late", 0, &[]);
        late.start_at = Some("2026-12-24T23:00:00Z".parse().unwrap());
        let items = [late];
        let places = arrange(&items, 1);
        assert_eq!((places.now, places.columns[0]), (0, 1));
        let place = dropped(&items, &places, 0, 0, places.left(0) + CLIP.x / 2.0);
        assert_eq!(place.start_at, None);
    }

    /// Checks that clips that run at the same time stand below each other.
    #[test]
    fn parallel_clips_share_a_column() {
        let working = |run: &str, active| {
            let mut item = item(run, 0, &[]);
            (item.started, item.active, item.parallel) = (true, active, true);
            item
        };
        let mut beside = item("beside", 0, &[]);
        beside.parallel = true;
        let mut later = item("later", 0, &["queued"]);
        later.parallel = true;
        let items = [
            working("a", true),
            working("stuck", false),
            working("b", true),
            item("queued", 0, &[]),
            item("second", 0, &[]),
            beside,
            later,
            item("other", 1, &[]),
        ];
        let places = arrange(&items, 2);
        assert_eq!(places.now, 2);
        assert_eq!(places.columns, [1, 0, 1, 2, 3, 2, 3, 2]);
        assert_eq!(places.rows, [0, 0, 1, 0, 0, 1, 1, 0]);
        assert_eq!(places.heights, [2, 1]);
        assert_eq!(places.top(2), 2.0 * LANE + ROW);
    }

    /// Checks that a circle in the form doesn't hang the window.
    #[test]
    fn circles_end() {
        let items = [item("a", 0, &["b"]), item("b", 1, &["a"])];
        assert_eq!(arrange(&items, 2).columns.len(), 2);
    }
}
