//! The timeline: one lane per agent, one clip per handoff, in the order in which they start.
//!
//! It shows an order and not a scale, since nobody knows how long an agent will take. What is over
//! stands left of the line for now. The clips of one row take turns, and rows run at the same time.

use super::mentions::quoted;
use super::needs::Need;
use super::project::{color_of, step_of};
use super::{Dashboard, Mood, Notice, current_task, duration, moment, name_of, theme};
use crate::engine::Arrangement;
use crate::ipc::Request;
use crate::model::{Phase, Run, RunControl, TaskStatus};
use egui::{
    Align2, CentralPanel, Color32, CornerRadius, CursorIcon, Frame, Margin, Rect, ScrollArea,
    Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use jiff::Timestamp;
use std::collections::{BTreeMap, BTreeSet};
use theme::Tone;

/// The size of a clip.
const CLIP: egui::Vec2 = vec2(188.0, 104.0);
/// The room between two clips.
const GAP: f32 = 16.0;
/// The extra room for the line of a time.
const MARK: f32 = 18.0;
/// The height from one row to the next.
const ROW: f32 = CLIP.y + 12.0;
/// The room above the first row of a lane.
const ABOVE: f32 = 18.0;
/// The room below the last row of a lane, where a clip can be dropped to get a row of its own.
const BELOW: f32 = 46.0;
/// The height above the lanes, for the times.
const TOP: f32 = 40.0;
/// The width of the heads on the left.
const HEADS: f32 = 128.0;
/// Where the line for now stands at first, as a part of the width.
const CENTER: f32 = 0.4;
/// How many finished clips stand below each other at most.
const STACK: usize = 3;
/// How close to the edge a clip has to be dragged to scroll.
const EDGE: f32 = 36.0;

/// The new handoff that a person puts on the timeline.
#[derive(Debug, Clone)]
pub(super) struct Draft {
    /// Its name.
    pub title: String,
    /// Who does it.
    pub provider: String,
    /// Its place, in which an empty ID stands for it.
    pub place: Arrangement,
}

/// What the timeline is used for.
#[derive(Debug, Clone, Copy)]
pub(super) enum Use<'a> {
    /// To look at handoffs and to move them.
    Plan,
    /// To find a place for a new handoff.
    Place(&'a Draft),
}

/// What a person did on the timeline.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Click {
    /// A clip was clicked.
    Clip(String),
    /// A clip was dragged to the lane of a provider and a place in it.
    Drop(String, String, Arrangement),
    /// The flag of a time was clicked.
    Time(Timestamp),
    /// A new time is wanted.
    NewTime,
    /// The timeline beside the clips was clicked.
    Beside,
}

/// What should come into view.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Reveal {
    /// The clip of a run.
    Clip(String),
    /// The line of a time.
    Time(Timestamp),
}

/// Which part of the timeline is in view.
#[derive(Debug, Default)]
pub(super) struct Scroll {
    /// The project that it belongs to.
    project: String,
    /// Where the line for now was.
    now: f32,
    /// How far it is scrolled to the right.
    offset: f32,
    /// Where it should scroll to instead.
    wanted: Option<f32>,
}

/// How far the handoff of a clip is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Stage {
    /// Nothing of it was started.
    #[default]
    Waiting,
    /// Work on it was started, but no agent is on it.
    Started,
    /// An agent works on it.
    Active,
    /// It is done or was cancelled.
    Over,
}

/// What a handoff on hold means for its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hold {
    /// The row goes on without it.
    Skipped,
    /// Nothing behind it starts.
    Stops,
}

/// A clip on the timeline.
#[derive(Debug, Clone, Default)]
struct Item {
    /// The run. Empty for a handoff that has no place yet.
    run: String,
    /// Its name.
    title: String,
    /// What it waits for or how far it is.
    text: String,
    /// The index of its lane.
    lane: usize,
    /// How far it is.
    stage: Stage,
    /// The row that it shares with others, or `None` if it has one of its own.
    row: Option<u32>,
    /// Whether a person has to say yes first.
    asks: bool,
    /// The runs that come first.
    after: Vec<String>,
    /// The run that it stands below, if that one hasn't started.
    beside: Option<String>,
    /// Whether it is on hold, and how.
    hold: Option<Hold>,
    /// The time before which it doesn't start, if that is still ahead.
    start_at: Option<Timestamp>,
    /// When the first work on it began and the last one ended, if it is over.
    time: Option<(Timestamp, Timestamp)>,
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
    /// How many rows every lane has room for, if that is more.
    room: Vec<usize>,
    /// The first column of what hasn't started.
    now: usize,
    /// The first column after each time.
    times: Vec<(usize, Timestamp)>,
}

impl Places {
    /// Returns the upper edge of `lane` below the times, or the lower edge of the last one.
    fn top(&self, lane: usize) -> f32 {
        let above = self.heights.iter().enumerate().take(lane);
        let room = |lane| self.room.get(lane).copied().unwrap_or_default();
        above
            .map(|(lane, rows)| *rows.max(&room(lane)))
            .map(|rows| ABOVE + ROW * (rows - 1) as f32 + CLIP.y + BELOW)
            .sum()
    }

    /// Returns the lane and the row at the height `y` below the times. Below the last row is a new one.
    fn at(&self, y: f32) -> (usize, usize) {
        let below = (1..self.heights.len()).filter(|lane| self.top(*lane) <= y);
        let lane = below.count();
        // The border between two rows is in the middle of the room between them.
        let inside = y - self.top(lane) - ABOVE + (ROW - CLIP.y) / 2.0;
        let row = (inside / ROW).max(0.0) as usize;
        (lane, row.min(self.heights[lane]))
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

/// Returns the indices of what waits and can't be passed by the item at `index`: what it comes after or
/// stands below, and what is in front of it in its row and stands below something itself.
fn earlier_than<'a>(
    items: &'a [Item],
    places: &'a Places,
    index: usize,
) -> impl Iterator<Item = usize> + 'a {
    let item = &items[index];
    (0..items.len()).filter(move |other| {
        let earlier = &items[*other];
        let same_row = earlier.lane == item.lane && places.rows[*other] == places.rows[index];
        let ahead = same_row && *other < index && earlier.beside.is_some();
        let named = item.after.contains(&earlier.run) || item.beside.as_ref() == Some(&earlier.run);
        earlier.stage == Stage::Waiting && *other != index && (ahead || named)
    })
}

/// Returns the latest of the times that each of `items` and everything before it wait for.
fn waits_until(items: &[Item], places: &Places) -> Vec<Option<Timestamp>> {
    let mut times: Vec<Option<Timestamp>> = items.iter().map(|item| item.start_at).collect();
    // The scheduler refuses circles, but nothing here may depend on that.
    for _ in 0..items.len() {
        let next = |index: usize| {
            let earlier = earlier_than(items, places, index).map(|other| times[other]);
            earlier.chain([times[index]]).max().flatten()
        };
        let later: Vec<_> = (0..items.len()).map(next).collect();
        if later == times {
            break;
        }
        times = later;
    }
    times
}

/// Finds a row for each of `items` that isn't over. Shared rows come first and have no gaps.
fn arrange_rows(items: &[Item], places: &mut Places) {
    for lane in 0..places.heights.len() {
        let own = |item: &Item| item.lane == lane && item.stage != Stage::Over;
        let open = items.iter().filter(|item| own(item));
        let shared: BTreeSet<u32> = open.filter_map(|item| item.row).collect();
        let mut free = shared.len();
        for (index, item) in items.iter().enumerate().filter(|(_, item)| own(item)) {
            places.rows[index] = match item.row {
                Some(row) => shared.range(..row).count(),
                None => {
                    free += 1;
                    free - 1
                }
            };
        }
        places.heights[lane] = free.max(1);
    }
}

/// Puts what is over or was started in front of the line for now.
fn arrange_past(items: &[Item], places: &mut Places) {
    let lanes = places.heights.len();
    let mut started = vec![0; lanes];
    let mut history: Vec<Vec<Vec<usize>>> = Vec::new();
    for (lane, most) in started.iter_mut().enumerate() {
        for row in 0..places.heights[lane] {
            let own = |index: &usize| {
                let item = &items[*index];
                let begun = matches!(item.stage, Stage::Started | Stage::Active);
                item.lane == lane && begun && places.rows[*index] == row
            };
            *most = (0..items.len()).filter(own).count().max(*most);
        }
        let over = |index: &usize| items[*index].lane == lane && items[*index].stage == Stage::Over;
        let mut over: Vec<usize> = (0..items.len()).filter(over).collect();
        over.sort_by_key(|index| items[*index].time);
        let mut stacks: Vec<Vec<usize>> = Vec::new();
        for index in over {
            let together = |other: &usize| match (items[*other].time, items[index].time) {
                (Some((_, end)), Some((begin, _))) => begin < end,
                _ => false,
            };
            match stacks.last_mut() {
                Some(last) if last.len() < STACK && last.iter().all(together) => last.push(index),
                _ => stacks.push(vec![index]),
            }
        }
        history.push(stacks);
    }
    let widths = history.iter().zip(&started);
    let widths = widths.map(|(stacks, started)| stacks.len() + started);
    places.now = widths.max().unwrap_or(0);
    for (lane, stacks) in history.iter().enumerate() {
        let first = places.now - started[lane] - stacks.len();
        for (column, stack) in stacks.iter().enumerate() {
            for (row, index) in stack.iter().enumerate() {
                places.columns[*index] = first + column;
                places.rows[*index] = row;
            }
            places.heights[lane] = places.heights[lane].max(stack.len());
        }
        // What an agent works on is closest to the line.
        for row in 0..places.heights[lane] {
            let mut column = places.now;
            for stage in [Stage::Active, Stage::Started] {
                for (index, item) in items.iter().enumerate().rev() {
                    if item.lane == lane && item.stage == stage && places.rows[index] == row {
                        column -= 1;
                        places.columns[index] = column;
                    }
                }
            }
        }
    }
}

/// Finds a place for each of `items`, which are in the order of the queue. There is room behind each of
/// the `marks`, which are times that a person added.
fn arrange(items: &[Item], lanes: usize, marks: &BTreeSet<Timestamp>) -> Places {
    let mut places = Places {
        columns: vec![0; items.len()],
        rows: vec![0; items.len()],
        heights: vec![1; lanes],
        ..Places::default()
    };
    arrange_rows(items, &mut places);
    arrange_past(items, &mut places);
    let waiting = items.iter().enumerate();
    let waiting = waiting.filter(|(_, item)| item.stage == Stage::Waiting);
    let mut groups: BTreeMap<Option<Timestamp>, Vec<usize>> = BTreeMap::new();
    groups.entry(None).or_default();
    for mark in marks {
        groups.entry(Some(*mark)).or_default();
    }
    let until = waits_until(items, &places);
    for (index, _) in waiting {
        groups.entry(until[index]).or_default().push(index);
    }
    let (mut first, mut end) = (places.now, places.now);
    for (time, mut open) in groups {
        if let Some(time) = time {
            // There is always room before a time, so that a clip can be dragged there.
            first = end.max(first + 1);
            places.times.push((first, time));
        }
        let mut free: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        while !open.is_empty() {
            let waits = |index: usize| {
                let mut earlier = earlier_than(items, &places, index);
                earlier.any(|other| open.contains(&other))
            };
            let ready = open.iter().position(|index| !waits(*index));
            let index = open.remove(ready.unwrap_or(0));
            let known = items.iter().zip(&places.columns);
            let after = known.filter_map(|(other, column)| {
                if items[index].after.contains(&other.run) {
                    Some(column + 1)
                } else {
                    let above = items[index].beside.as_ref() == Some(&other.run);
                    above.then_some(*column)
                }
            });
            let after = after.max().unwrap_or(0);
            let next = free.entry((items[index].lane, places.rows[index]));
            let next = next.or_insert(first);
            let column = after.max(*next);
            *next = column + 1;
            places.columns[index] = column;
            end = end.max(column + 1);
        }
    }
    places
}

/// Returns the indices of what waits in this row, in its order and without `moved`.
fn row_of(
    items: &[Item],
    places: &Places,
    moved: usize,
    (lane, row): (usize, usize),
) -> Vec<usize> {
    let own = |index: &usize| {
        let item = &items[*index];
        let waits = item.stage == Stage::Waiting && item.lane == lane;
        waits && *index != moved && places.rows[*index] == row
    };
    let mut others: Vec<usize> = (0..items.len()).filter(own).collect();
    others.sort_by_key(|index| places.columns[*index]);
    others
}

/// Returns the column whose clips are closest to `x`.
fn column_at(places: &Places, x: f32) -> usize {
    let far = |column: usize| (places.left(column) + CLIP.x / 2.0 - x).abs();
    let last = places.columns.iter().max().map_or(0, |last| last + 1);
    let columns = places.now..=last.max(places.now);
    let closest = columns.min_by(|a, b| far(*a).total_cmp(&far(*b)));
    closest.unwrap_or(places.now)
}

/// Returns the index of the item that `moved` stands below or above when its middle is dropped at `x` in
/// this lane and row. There is none if it comes right after the one in front of it, or is the first one.
fn beside(
    items: &[Item],
    places: &Places,
    marks: &BTreeSet<Timestamp>,
    moved: usize,
    at: (usize, usize),
    x: f32,
) -> Option<usize> {
    let own = &items[moved];
    // The others close the gap that it leaves, so their columns can change.
    let from = (own.lane, places.rows[moved]);
    let row = row_of(items, places, moved, from);
    let next = row
        .iter()
        .find(|index| places.columns[**index] > places.columns[moved]);
    let next = next.map(|index| items[*index].run.clone());
    let mut others = items.to_vec();
    others.remove(moved);
    for other in &mut others {
        if other.beside.as_ref() == Some(&own.run) {
            other.beside = next.clone().filter(|next| *next != other.run);
        }
    }
    let after = arrange(&others, places.heights.len(), marks);
    let column = |index: usize| after.columns[index - usize::from(index > moved)];
    let sections = |x: f32| {
        let times = places.times.iter();
        times
            .filter(move |(first, _)| places.line(*first) <= x)
            .count()
    };
    let section = sections(x);
    let middle = |index: usize| places.left(places.columns[index]) + CLIP.x / 2.0;
    let together = |index: &usize| sections(middle(*index)) == section;
    let row = row_of(items, places, moved, at);
    let ahead = row.iter().filter(|index| middle(**index) < x);
    let last = ahead
        .filter(|index| together(index))
        .map(|index| column(*index) + 1);
    let start = match section.checked_sub(1) {
        None => after.now,
        Some(before) => {
            let (_, time) = places.times[before];
            after.times.iter().find(|(_, own)| *own == time)?.0
        }
    };
    let usual = last.max().unwrap_or(start);
    // Whether it would wait for itself below the one at `index`.
    let circle = |index: usize| {
        let mut open = vec![index];
        let mut seen = BTreeSet::new();
        while let Some(index) = open.pop() {
            let earlier = items.iter().enumerate();
            let earlier = earlier.filter(|(_, other)| items[index].after.contains(&other.run));
            let earlier = earlier.map(|(index, _)| index);
            open.extend(earlier.filter(|index| seen.insert(*index)));
        }
        seen.contains(&moved)
    };
    let can = |index: &usize| {
        let other = &items[*index];
        let elsewhere = (other.lane, places.rows[*index]) != at;
        elsewhere && *index != moved && other.stage == Stage::Waiting && together(index)
    };
    let known: Vec<usize> = (0..items.len())
        .filter(can)
        .filter(|index| !circle(*index))
        .collect();
    let wanted = column_at(places, x);
    let far = |index: &usize| {
        let lanes = items[*index].lane.abs_diff(at.0);
        (lanes, places.rows[*index].abs_diff(at.1))
    };
    // Without a clip in the column, the closest one in front of it decides.
    let shown = |index: &&usize| places.columns[**index] <= wanted;
    let closest = known.iter().filter(shown).max_by_key(|index| {
        let far = far(index);
        (places.columns[**index], std::cmp::Reverse(far))
    });
    closest.copied().filter(|index| column(*index) > usual)
}

/// Returns the place that `moved` gets when its middle is dropped at `x` in this lane and row. There is
/// room behind each of the `marks`.
///
/// The place says everything. So in another row it no longer waits for what it was planned after.
fn dropped(
    items: &[Item],
    places: &Places,
    marks: &BTreeSet<Timestamp>,
    moved: usize,
    (lane, row): (usize, usize),
    x: f32,
) -> Arrangement {
    let item = &items[moved];
    let before = |index: usize| places.left(places.columns[index]) + CLIP.x / 2.0 < x;
    let others = row_of(items, places, moved, (lane, row));
    let place = others.iter().filter(|index| before(**index)).count();
    let mut order: Vec<String> = others
        .iter()
        .map(|index| items[*index].run.clone())
        .collect();
    order.insert(place, item.run.clone());
    let times = places.times.iter().rev();
    let mut times = times.filter(|(column, _)| places.line(*column) <= x);
    let stays = item.lane == lane && places.rows[moved] == row;
    let known = |id: &&String| {
        let position = items.iter().position(|other| other.run == **id);
        let earlier =
            position.is_none_or(|index| items[index].stage != Stage::Waiting || before(index));
        stays && earlier
    };
    let after: Vec<String> = item.after.iter().filter(known).cloned().collect();
    let mut rows = BTreeMap::new();
    // A handoff without a place needs one in any case.
    if !stays || item.run.is_empty() {
        let own = items.iter().zip(&places.rows);
        let own = own.filter(|(other, _)| other.lane == lane && other.stage != Stage::Over);
        rows.extend(own.map(|(other, row)| (other.run.clone(), *row as u32)));
        rows.insert(item.run.clone(), row as u32);
    }
    let beside = beside(items, places, marks, moved, (lane, row), x);
    Arrangement {
        beside: beside.map(|index| items[index].run.clone()),
        start_at: times.next().map(|(_, time)| *time),
        after,
        order,
        rows,
    }
}

/// Returns the middle of the gap that a clip would go into if it was dropped like in dropped().
fn gap(items: &[Item], places: &Places, moved: usize, at: (usize, usize), x: f32) -> f32 {
    let others = row_of(items, places, moved, at);
    let left = |index: &usize| places.left(places.columns[*index]);
    let next = others.iter().find(|index| left(index) + CLIP.x / 2.0 >= x);
    let last = others.iter().rfind(|index| left(index) + CLIP.x / 2.0 < x);
    let times = places.times.iter().map(|(column, _)| *column);
    let mut lines: Vec<f32> = times.map(|column| places.line(column)).collect();
    lines.insert(0, places.line(places.now));
    let line = lines.iter().rfind(|line| **line <= x).unwrap_or(&lines[0]);
    let first = line + MARK - GAP / 2.0;
    let behind = last.map_or(first, |last| (left(last) + CLIP.x + GAP / 2.0).max(first));
    let end = lines.iter().find(|line| **line > x);
    match (next, end) {
        // Something later in the row can stand behind another time.
        (Some(next), Some(end)) if left(next) > *end => behind,
        (Some(next), _) => (left(next) - GAP / 2.0).max(first),
        (None, _) => behind,
    }
}

impl Dashboard {
    /// Draws the page of `project`: its timeline and the panel of the selected handoff.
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
            let area = ScrollArea::vertical().auto_shrink(false);
            area.show_viewport(ui, |ui, view| {
                let top = Margin {
                    bottom: 8,
                    ..Margin::symmetric(44, 32)
                };
                Frame::new()
                    .inner_margin(top)
                    .show(ui, |ui| self.show_header(ui, project, needs));
                match self.show_lanes(ui, project, Use::Plan, now) {
                    Some(Click::Clip(id)) if self.selected.as_ref() == Some(&id) => {
                        self.selected = None;
                    }
                    Some(Click::Clip(id)) => self.select(&id),
                    Some(Click::Beside) => self.selected = None,
                    Some(Click::Drop(id, provider, place)) => self.move_clip(id, provider, place),
                    Some(Click::Time(time)) => self.open_time(project, Some(time)),
                    Some(Click::NewTime) => self.open_time(project, None),
                    None => {}
                }
                let below = Frame::new().inner_margin(Margin::symmetric(44, 20));
                below.show(ui, |ui| self.show_below(ui, project, now));
                if self.selected.is_some() {
                    // A shorter panel would otherwise pull the whole page down. There is never more
                    // empty room than the longest panel needed.
                    let own = ui.min_rect();
                    self.reach = self.reach.max(own.height());
                    ui.expand_to_include_y(own.top() + view.max.y.min(self.reach));
                } else {
                    self.reach = 0.0;
                }
            });
        });
    }

    /// Draws what is below the timeline of `project`.
    fn show_below(&mut self, ui: &mut Ui, project: &str, now: Timestamp) {
        let selected = self
            .selected
            .as_ref()
            .and_then(|id| self.state.runs.get(id));
        if let Some(run) = selected.filter(|run| run.project == project).cloned() {
            self.show_panel(ui, &run, now);
            return;
        }
        self.selected = None;
        if self.runs_of(project).is_empty() {
            theme::title(ui, "Nothing to do yet.", 30.0);
            theme::note(
                ui,
                "Add a handoff here, or ask Claude or Codex in one of your own sessions to write \
                handoffs for ettin.",
            );
            return;
        }
        for text in [
            "Click a handoff to read it or to change it.",
            "Drag it left or right to change the order, or to the other agent.",
            "Drag it to a row below to run it at the same time. It starts together with the one above it.",
            "Drag it past a time to make it wait until then.",
        ] {
            ui.label(theme::strong(text, 17.0));
        }
    }

    /// Sends the new place of the run called `id`.
    fn move_clip(&mut self, id: String, provider: String, place: Arrangement) {
        let Some(run) = self.state.runs.get(&id) else {
            return;
        };
        let open = |other: &&String| {
            let other = self.state.runs.get(*other);
            other.is_some_and(|other| !other.is_done())
        };
        let lost = run.after.iter().filter(open);
        let lost: Vec<String> = lost
            .filter(|other| !place.after.contains(other))
            .map(|other| quoted(&self.title_of(other)))
            .collect();
        if !lost.is_empty() {
            let title = quoted(&run.title);
            let text = format!("{title} no longer waits for {}.", lost.join(" and "));
            self.notice = Some(Notice::new(text, false));
        }
        let task = current_task(run);
        if task.is_some_and(|task| task.spec.provider != provider) {
            self.choices.remove(&id);
        }
        self.change(vec![Request::Arrange {
            run: id,
            provider: Some(provider),
            place,
        }]);
    }

    /// Returns when the first work on every run began and when the last one ended.
    fn spans(&self) -> BTreeMap<&str, (Timestamp, Timestamp)> {
        let mut spans: BTreeMap<&str, (Timestamp, Timestamp)> = BTreeMap::new();
        for attempt in self.state.attempts.values() {
            let end = match attempt.phase {
                Phase::Finished { at, .. } => at,
                Phase::Reserved | Phase::Running { .. } => attempt.reserved_at,
            };
            let known = spans.entry(&attempt.run);
            let known = known.or_insert((attempt.reserved_at, end));
            *known = (known.0.min(attempt.reserved_at), known.1.max(end));
        }
        spans
    }

    /// Returns the clips of `project`, with the new handoff if there is one.
    fn items(&self, project: &str, lanes: &[String], mode: Use<'_>, now: Timestamp) -> Vec<Item> {
        let lane_of = |provider: &str| {
            let found = lanes.iter().position(|lane| lane == provider);
            found.unwrap_or_default()
        };
        let spans = self.spans();
        let mut items = Vec::new();
        for run in self.runs_of(project) {
            let Some(task) = current_task(run) else {
                continue;
            };
            let active = task.status == TaskStatus::Active;
            let stage = match (active, run.is_over(), run.has_started()) {
                (true, ..) => Stage::Active,
                (_, true, _) => Stage::Over,
                (_, _, true) => Stage::Started,
                _ => Stage::Waiting,
            };
            let span = spans.get(run.id.as_str()).copied();
            if stage == Stage::Over && span.is_none() && !run.is_done() {
                // It was removed before anything happened.
                continue;
            }
            let span = span.unwrap_or((run.submitted_at, run.submitted_at));
            let text = match task.status {
                _ if stage == Stage::Over => {
                    let end = moment(span.1, now);
                    if run.control == RunControl::Cancelled && !run.is_done() {
                        format!("Cancelled. {end}")
                    } else {
                        end
                    }
                }
                TaskStatus::Active => {
                    let attempts = self.attempts(&run.id, &task.spec.id);
                    let time = attempts.last().map(|attempt| duration(attempt, now));
                    format!("{} in{}", time.unwrap_or_default(), step_of(run, task))
                }
                TaskStatus::Partial | TaskStatus::Blocked => "Needs you".to_owned(),
                TaskStatus::Pending | TaskStatus::Done => {
                    self.why(run, task, now) + &step_of(run, task)
                }
            };
            items.push(Item {
                run: run.id.clone(),
                title: run.title.clone(),
                text,
                lane: lane_of(&task.spec.provider),
                stage,
                row: run.shared_row(),
                asks: run.approved_at.is_none(),
                after: run.after.clone(),
                beside: run.beside.clone().filter(|other| {
                    let other = self.state.runs.get(other);
                    other.is_some_and(|other| !other.has_started() && !other.is_over())
                }),
                hold: match run.control {
                    RunControl::Paused => Some(Hold::Skipped),
                    RunControl::Barrier => Some(Hold::Stops),
                    RunControl::Active | RunControl::Cancelled => None,
                },
                start_at: run.start_at.filter(|at| *at > now),
                time: (stage == Stage::Over).then_some(span),
            });
        }
        if let Use::Place(draft) = mode {
            let place = &draft.place;
            for item in &mut items {
                item.row = place.rows.get(&item.run).copied().or(item.row);
            }
            let own = Item {
                title: draft.title.clone(),
                text: "Drag it to its place".to_owned(),
                lane: lane_of(&draft.provider),
                row: place.rows.get("").copied(),
                after: place.after.clone(),
                beside: place.beside.clone(),
                start_at: place.start_at,
                ..Item::default()
            };
            let mut later = place.order.iter().skip_while(|id| !id.is_empty()).skip(1);
            let next = later.find_map(|id| items.iter().position(|item| item.run == *id));
            items.insert(next.unwrap_or(items.len()), own);
        }
        items
    }

    /// Returns the providers that get a lane.
    fn lanes(&self, project: &str) -> Vec<String> {
        let mut lanes = self.options.providers.clone();
        for run in self.runs_of(project) {
            let task = current_task(run);
            if let Some(task) = task.filter(|task| !lanes.contains(&task.spec.provider)) {
                lanes.push(task.spec.provider.clone());
            }
        }
        lanes
    }

    /// Returns the times that a person added to the timeline of `project` and that are still ahead.
    fn marks(&self, project: &str, now: Timestamp) -> BTreeSet<Timestamp> {
        let own = self.times.get(project).into_iter().flatten();
        own.copied().filter(|time| *time > now).collect()
    }

    /// Returns the place at the end of the first row of `provider` for a new handoff, where it only runs
    /// next to others if a person drags it away.
    pub(super) fn last_place(&self, project: &str, provider: &str, now: Timestamp) -> Arrangement {
        let lanes = self.lanes(project);
        let mut items = self.items(project, &lanes, Use::Plan, now);
        let lane = lanes.iter().position(|lane| lane == provider);
        let lane = lane.unwrap_or_default();
        items.push(Item {
            lane,
            ..Item::default()
        });
        let marks = BTreeSet::new();
        let places = arrange(&items, lanes.len(), &marks);
        let last = places.columns.iter().max().map_or(0, |last| last + 1);
        let end = places.left(last) + CLIP.x / 2.0;
        let mut place = dropped(&items, &places, &marks, items.len() - 1, (lane, 0), end);
        // Being the last one is no reason to wait for the time of another one or a longer row.
        place.start_at = None;
        place.beside = None;
        place
    }

    /// Draws the lanes and returns what a person did with them.
    pub(super) fn show_lanes(
        &mut self,
        ui: &mut Ui,
        project: &str,
        mode: Use<'_>,
        now: Timestamp,
    ) -> Option<Click> {
        let lanes = self.lanes(project);
        let items = self.items(project, &lanes, mode, now);
        let marks = self.marks(project, now);
        let mut places = arrange(&items, lanes.len(), &marks);
        if self.selected.is_none() || self.scroll.project != project {
            self.rows.clear();
        }
        // A row that ends would otherwise pull the open panel up, away from the pointer.
        self.rows.resize(lanes.len(), 0);
        for (most, rows) in self.rows.iter_mut().zip(&places.heights) {
            *most = (*most).max(*rows);
        }
        places.room.clone_from(&self.rows);
        let height = TOP + places.top(lanes.len());
        let full = vec2(ui.available_width(), height);
        let (all, _) = ui.allocate_exact_size(full, Sense::hover());
        ui.painter().rect_filled(all, 0.0, theme::DEEP);
        for (index, lane) in lanes.iter().enumerate() {
            let top = all.top() + TOP + places.top(index);
            let line = Stroke::new(1.0, theme::LINE.gamma_multiply(0.6));
            ui.painter().hline(all.x_range(), top, line);
            let own = |item: &&Item| item.lane == index && item.stage == Stage::Active;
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
        let mut click = None;
        if self.is_online() && show_new_time(ui, all.min) {
            click = Some(Click::NewTime);
        }
        let inside = Rect::from_min_max(pos2(all.left() + HEADS, all.top()), all.max);
        let pad = (inside.width() * CENTER - places.line(places.now)).max(0.0);
        let line = pad + places.line(places.now);
        self.follow(project, line, line - inside.width() * CENTER);
        self.scroll_to_wanted(&items, &places, pad, inside.width());
        let columns = places.columns.iter().max().map_or(0, |last| last + 1);
        // While there is something to move, it can also go behind everything else.
        let columns = columns + usize::from(places.columns.iter().any(|own| *own >= places.now));
        let columns = places
            .times
            .iter()
            .map(|(first, _)| first + 1)
            .fold(columns, usize::max);
        let width = pad + places.left(columns) + GAP;
        // The line for now can always come to its usual place.
        let width = width.max(line + inside.width() * (1.0 - CENTER));
        // What is in view stays there, also if a clip that made the timeline longer moves away.
        let width = width.max(self.scroll.offset + inside.width());
        if let Some(wanted) = &mut self.scroll.wanted {
            // Further would only come back in the next frame. The clip in the hand needs to know too.
            *wanted = wanted.clamp(0.0, (width - inside.width()).max(0.0));
            self.scroll.offset = *wanted;
        }
        let builder = UiBuilder::new().max_rect(inside);
        let found = ui.scope_builder(builder, |ui| {
            ui.style_mut().always_scroll_the_only_direction = true;
            // It would pull the timeline back whenever that gets longer and scrolls at the same time.
            ui.spacing_mut().scroll.kinetic.rubber_band = false;
            let mut area = ScrollArea::horizontal()
                .id_salt("lanes")
                .auto_shrink(false)
                // Dragging moves clips, and beside them it is handled below.
                .scroll_source(egui::containers::scroll_area::ScrollSource {
                    drag: egui::containers::scroll_area::DragScroll::Never,
                    ..Default::default()
                });
            if let Some(wanted) = self.scroll.wanted.take() {
                area = area.horizontal_scroll_offset(wanted);
            }
            let shown = area.show(ui, |ui| {
                let (area, back) =
                    ui.allocate_exact_size(vec2(width, height), Sense::click_and_drag());
                if back.dragged() {
                    self.scroll.wanted = Some(self.scroll.offset - back.drag_delta().x);
                }
                let beside = back.clicked().then_some(Click::Beside);
                let area = Rect::from_min_max(area.min + vec2(pad, 0.0), area.max);
                let time = paint_times(ui, &places, area, now);
                let clip = self.show_clips(ui, &items, (&places, &marks), &lanes, area, mode);
                clip.or(time.map(Click::Time)).or(beside)
            });
            self.scroll.offset = shown.state.clamped_offset().x;
            shown.inner
        });
        self.keep_wheel(ui, all, inside);
        click.or(found.inner)
    }

    /// Keeps the mouse wheel for the timeline while the pointer is on `all` of it.
    ///
    /// Its clips are `inside`, where they scroll by themselves until they are at the end. Without this,
    /// the page would go on scrolling from there.
    fn keep_wheel(&mut self, ui: &Ui, all: Rect, inside: Rect) {
        if !ui.rect_contains_pointer(all) {
            return;
        }
        let moved = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta));
        let way = moved.x + moved.y;
        if way != 0.0 && !ui.rect_contains_pointer(inside) {
            let offset = self.scroll.wanted.unwrap_or(self.scroll.offset);
            self.scroll.wanted = Some(offset - way);
            ui.ctx().request_repaint();
        }
    }

    /// Keeps the line for now, which is at `line`, where it was, also if more is in front of it by now.
    /// A project that wasn't shown before begins at `first`.
    fn follow(&mut self, project: &str, line: f32, first: f32) {
        if self.scroll.project != project {
            self.scroll = Scroll {
                project: project.to_owned(),
                now: line,
                offset: first,
                wanted: Some(first),
            };
        } else if self.scroll.now != line {
            let offset = self.scroll.wanted.unwrap_or(self.scroll.offset);
            self.scroll.wanted = Some(offset + line - self.scroll.now);
            self.scroll.now = line;
        }
    }

    /// Scrolls to what should come into view, unless it is there already.
    fn scroll_to_wanted(&mut self, items: &[Item], places: &Places, pad: f32, width: f32) {
        let Some(wanted) = self.reveal.take() else {
            return;
        };
        let column = match &wanted {
            Reveal::Clip(id) => {
                let index = items.iter().position(|item| item.run == *id);
                index.map(|index| places.columns[index])
            }
            Reveal::Time(time) => {
                let found = places.times.iter().find(|(_, own)| own == time);
                found.map(|(column, _)| *column)
            }
        };
        let Some(column) = column else {
            return;
        };
        let left = pad + places.line(column);
        let right = pad + places.left(column) + CLIP.x + GAP;
        let offset = self.scroll.wanted.unwrap_or(self.scroll.offset);
        if left < offset || right > offset + width {
            self.scroll.wanted = Some((left + right - width) / 2.0);
        }
    }

    /// Draws the clips into `area` and returns what a person did with them.
    fn show_clips(
        &mut self,
        ui: &mut Ui,
        items: &[Item],
        (places, marks): (&Places, &BTreeSet<Timestamp>),
        lanes: &[String],
        area: Rect,
        mode: Use<'_>,
    ) -> Option<Click> {
        let rects: Vec<Rect> = items
            .iter()
            .zip(places.columns.iter().zip(&places.rows))
            .map(|(item, (column, row))| {
                let lane = area.top() + TOP + places.top(item.lane);
                let top = lane + ABOVE + ROW * *row as f32;
                let left = area.left() + places.left(*column);
                Rect::from_min_size(pos2(left, top), CLIP)
            })
            .collect();
        paint_arrows(ui, items, places, &rects);
        let mut click = None;
        let mut lifted = None;
        for (index, (item, rect)) in items.iter().zip(&rects).enumerate() {
            let own = match mode {
                Use::Plan => false,
                Use::Place(_) => item.run.is_empty(),
            };
            let sense = match mode {
                Use::Plan if item.stage == Stage::Waiting && self.is_online() => {
                    Sense::click_and_drag()
                }
                Use::Place(_) if own => Sense::drag(),
                Use::Place(_) => Sense::hover(),
                Use::Plan => Sense::click(),
            };
            let chosen = matches!(mode, Use::Plan) && self.selected.as_ref() == Some(&item.run);
            let response = ui.interact(*rect, ui.scope_id().with(("clip", &item.run)), sense);
            response.widget_info(|| {
                let role = egui::Role::Button;
                egui::WidgetInfo::selected(role, sense != Sense::hover(), chosen, &item.title)
            });
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.set_description(item.text.clone());
            });
            let look = Look {
                shades: color_of(&lanes[item.lane]),
                own,
                chosen: chosen || response.has_focus(),
                hovered: sense != Sense::hover() && response.hovered(),
            };
            if response.clicked() {
                click = Some(Click::Clip(item.run.clone()));
            }
            // Letting go clears where the pointer was pressed, so the way is remembered. The timeline
            // can scroll below the clip meanwhile.
            let way = response.id.with("way");
            if response.drag_started() {
                let start = (egui::Vec2::ZERO, self.scroll.offset);
                ui.data_mut(|data| data.insert_temp(way, start));
            }
            let start = ui.data(|data| data.get_temp::<(egui::Vec2, f32)>(way));
            let start = start.filter(|_| response.dragged() || response.drag_stopped());
            if let Some((mut moved, from)) = start {
                if response.dragged() {
                    moved = response.total_drag_delta().unwrap_or(moved);
                    ui.data_mut(|data| data.insert_temp(way, (moved, from)));
                }
                let moved = moved + vec2(self.scroll.offset - from, 0.0);
                let shifted = rect.translate(moved);
                let middle = shifted.center() - area.min;
                let at = places.at(middle.y - TOP);
                let place = dropped(items, places, marks, index, at, middle.x);
                let text = self.told(items, places, index, at, &place);
                if response.drag_stopped() {
                    let lane = lanes[at.0].clone();
                    click = Some(Click::Drop(item.run.clone(), lane, place));
                    // From the next frame on it is in its new place.
                    ui.ctx().request_repaint();
                } else {
                    self.scroll_at_edge(ui, shifted);
                    paint_target(ui, items, places, index, area, (at, middle.x), &place);
                }
                lifted = Some((index, shifted, look, text));
                continue;
            }
            if sense == Sense::hover() {
                if ui.is_rect_visible(rect.expand(8.0)) {
                    paint_clip(ui, item, *rect, &look);
                }
                continue;
            }
            response.on_hover_cursor(if sense == Sense::click() {
                CursorIcon::PointingHand
            } else {
                CursorIcon::Grab
            });
            if ui.is_rect_visible(rect.expand(8.0)) {
                paint_clip(ui, item, *rect, &look);
            }
        }
        // The clip in the hand is above all others.
        if let Some((index, rect, look, text)) = lifted {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            let item = Item {
                text,
                ..items[index].clone()
            };
            paint_clip(ui, &item, rect, &look);
        }
        click
    }

    /// Returns what it means to drop the item at `index` in this lane and row, which gives it this `place`.
    fn told(
        &self,
        items: &[Item],
        places: &Places,
        index: usize,
        at: (usize, usize),
        place: &Arrangement,
    ) -> String {
        if let Some(above) = &place.beside {
            return format!("With {}", quoted(&self.title_of(above)));
        }
        let ahead = place.order.iter().take_while(|id| **id != items[index].run);
        match (ahead.last(), place.start_at) {
            (Some(last), _) => format!("After {}", quoted(&self.title_of(last))),
            (None, Some(time)) => moment(time, self.clock.now()),
            (None, None) if at.1 == places.heights[at.0] => "Runs at the same time".to_owned(),
            (None, None) => "First in its row".to_owned(),
        }
    }

    /// Scrolls while a person holds a clip, which is at `rect`, at the edge of the timeline.
    fn scroll_at_edge(&mut self, ui: &Ui, rect: Rect) {
        let view = ui.clip_rect();
        let speed = 900.0 * ui.input(|input| input.stable_dt).min(0.05);
        let way = if rect.right() > view.right() + EDGE {
            speed
        } else if rect.left() < view.left() - EDGE && self.scroll.offset > 0.0 {
            -speed
        } else {
            return;
        };
        self.scroll.wanted = Some(self.scroll.offset + way);
        ui.ctx().request_repaint();
    }
}

/// Returns the place that `run` has now, to change only a part of it.
pub(super) fn kept(run: &Run) -> Arrangement {
    Arrangement {
        after: run.after.clone(),
        start_at: run.start_at,
        beside: run.beside.clone(),
        ..Arrangement::default()
    }
}

/// How a clip looks.
#[derive(Debug, Clone, Copy)]
struct Look {
    /// The shades of its agent.
    shades: theme::Shades,
    /// Whether everything is about this one now.
    own: bool,
    /// Whether it stands out.
    chosen: bool,
    /// Whether the pointer is on it.
    hovered: bool,
}

/// Paints one clip into `rect`.
fn paint_clip(ui: &Ui, item: &Item, rect: Rect, look: &Look) {
    let painter = ui.painter();
    let round = CornerRadius::same(12);
    let theme::Shades {
        light,
        bright,
        dark,
    } = look.shades;
    let (fill, edge, color) = match (look.own, item.stage) {
        (true, _) => (theme::DEEP, theme::YELLOW, theme::PAPER),
        (_, Stage::Over) => (dark, dark, theme::PAPER),
        (_, Stage::Started | Stage::Active) => (bright, bright, theme::INK),
        // The row passes it, so it is only an outline.
        _ if item.hold == Some(Hold::Skipped) => (theme::DEEP, light, theme::PAPER),
        _ if item.asks => (light, theme::YELLOW, theme::INK),
        _ => (light, light, theme::INK),
    };
    painter.rect(
        rect,
        round,
        fill,
        Stroke::new(3.0, edge),
        StrokeKind::Inside,
    );
    if item.hold == Some(Hold::Stops) && item.stage != Stage::Over {
        // A wall that nothing behind it gets past.
        let x = rect.right() + GAP / 2.0;
        let wall = Rect::from_center_size(pos2(x, rect.center().y), vec2(6.0, CLIP.y + 8.0));
        painter.rect_filled(wall, 3.0, theme::CARD);
    }
    if look.chosen {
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

/// Paints where the clip at `index` would go if it was dropped in this lane and row with its middle at
/// this distance from the left, which gives it this `place`.
fn paint_target(
    ui: &Ui,
    items: &[Item],
    places: &Places,
    index: usize,
    area: Rect,
    (at, x): ((usize, usize), f32),
    place: &Arrangement,
) {
    let painter = ui.painter();
    let top = area.top() + TOP + places.top(at.0) + ABOVE + ROW * at.1 as f32;
    let above = place.beside.as_ref();
    let above = above.and_then(|id| items.iter().position(|item| item.run == *id));
    let others = row_of(items, places, index, at);
    let column = above.map(|above| places.columns[above]);
    let free = column.filter(|column| others.iter().all(|own| places.columns[*own] != *column));
    let slot = |left: f32, height: f32| {
        let slot = Rect::from_min_size(pos2(area.left() + left, top), vec2(CLIP.x, height));
        let edge = Stroke::new(3.0, theme::YELLOW);
        let fill = theme::YELLOW.gamma_multiply(0.2);
        painter.rect(slot, 12.0, fill, edge, StrokeKind::Inside);
    };
    if at.1 == places.heights[at.0] {
        let bottom = area.top() + TOP + places.top(at.0 + 1);
        let strip = Rect::from_x_y_ranges(ui.clip_rect().x_range(), top - 4.0..=bottom - 6.0);
        painter.rect_filled(strip, 0.0, theme::YELLOW.gamma_multiply(0.12));
        let times = places.times.iter().rev();
        let mut times = times.filter(|(_, time)| Some(*time) == place.start_at);
        let first = times.next().map_or(places.now, |(first, _)| *first);
        slot(places.left(column.unwrap_or(first)), BELOW - 10.0);
        return;
    }
    if let Some(column) = free {
        slot(places.left(column), CLIP.y);
        return;
    }
    let x = area.left() + gap(items, places, index, at, x);
    let bar = Rect::from_center_size(pos2(x, top + CLIP.y / 2.0), vec2(6.0, CLIP.y));
    painter.rect_filled(bar, 3.0, theme::YELLOW);
}

/// Draws the button for a new time in the corner at `corner`, which looks like the flags of the others.
/// Returns true if it was clicked.
fn show_new_time(ui: &Ui, corner: egui::Pos2) -> bool {
    let name = "Add a time";
    let galley = ui
        .painter()
        .layout_no_wrap(name.to_owned(), theme::strong_font(14.0), theme::INK);
    let area = Rect::from_min_size(corner + vec2(8.0, 6.0), vec2(HEADS - 14.0, TOP - 12.0));
    let response = ui.interact(area, ui.scope_id().with("new time"), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let painter = ui.painter();
    painter.rect_filled(area, 8.0, theme::LILAC);
    if response.hovered() || response.has_focus() {
        painter.rect_filled(area, 8.0, theme::INK.gamma_multiply(0.12));
    }
    let center = area.left_center() + vec2(16.0, 0.0);
    let line = Stroke::new(1.8, theme::INK);
    painter.circle_stroke(center, 7.0, line);
    let hands = vec![center + vec2(0.0, -4.0), center, center + vec2(3.0, 2.0)];
    painter.add(Shape::line(hands, line));
    let text = pos2(center.x + 12.0, area.center().y - galley.size().y / 2.0);
    painter.galley(text, galley, theme::INK);
    let hint = "Adds a line for a time. Handoffs behind it wait until then.";
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.on_hover_text(hint).clicked()
}

/// Paints the lines for now and for every time that something waits for. Returns the time whose flag was
/// clicked.
fn paint_times(ui: &Ui, places: &Places, area: Rect, now: Timestamp) -> Option<Timestamp> {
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
        flag
    };
    line(places.now, "Now".to_owned(), theme::CARD);
    let mut clicked = None;
    for (column, time) in &places.times {
        let text = moment(*time, now);
        let flag = line(*column, text.clone(), theme::LILAC);
        let response = ui.interact(flag, ui.scope_id().with(("time", time)), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
        if response.hovered() || response.has_focus() {
            let tint = theme::INK.gamma_multiply(0.12);
            ui.painter().rect_filled(flag, 0.0, tint);
        }
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        if response.on_hover_text("Change this time").clicked() {
            clicked = Some(*time);
        }
    }
    clicked
}

/// Paints an arrow into every clip that waits for one in another row.
fn paint_arrows(ui: &Ui, items: &[Item], places: &Places, rects: &[Rect]) {
    for (index, (item, rect)) in items.iter().zip(rects).enumerate() {
        for (other_index, (other, from)) in items.iter().zip(rects).enumerate() {
            let same_row =
                other.lane == item.lane && places.rows[index] == places.rows[other_index];
            let waits = item.stage != Stage::Over && other.stage != Stage::Over;
            if same_row || !waits || !item.after.contains(&other.run) {
                continue;
            }
            let down = from.top() < rect.top();
            // Rows are closer to each other than lanes.
            let room = if other.lane == item.lane { 6.0 } else { 21.0 };
            let x = rect.left() + 22.0;
            let (start, end, turn) = if down {
                (from.bottom(), rect.top() - 3.0, rect.top() - room)
            } else {
                (from.top(), rect.bottom() + 3.0, rect.bottom() + room)
            };
            let back = if down { -8.0 } else { 8.0 };
            let stroke = Stroke::new(3.0, theme::CARD);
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
            row: Some(0),
            after: after.iter().map(ToString::to_string).collect(),
            ..Item::default()
        }
    }

    /// Returns a clip like item() that is as far as `stage`, in a row of its own.
    fn beside(run: &str, stage: Stage) -> Item {
        Item {
            stage,
            row: None,
            ..item(run, 0, &[])
        }
    }

    /// Returns where `items` are in two lanes without any other times.
    fn arranged(items: &[Item]) -> Places {
        arrange(items, 2, &BTreeSet::new())
    }

    /// Checks that clips stand after what they wait for, and behind the time they wait for.
    #[test]
    fn clips_follow_what_they_wait_for() {
        let night: Timestamp = "2026-12-24T23:00:00Z".parse().unwrap();
        let mut late = item("late", 1, &[]);
        late.start_at = Some(night);
        let mut works = item("works", 0, &[]);
        works.stage = Stage::Active;
        let items = [
            late,
            works,
            item("last", 0, &["late"]),
            item("check", 1, &["works"]),
            item("next", 0, &["check"]),
        ];
        let places = arranged(&items);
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
        let items = [
            item("a", 0, &[]),
            item("b", 0, &[]),
            item("c", 0, &["b"]),
            late,
        ];
        let places = arranged(&items);
        assert_eq!(places.columns, [0, 1, 2, 3]);
        let marks = BTreeSet::new();
        let dropped = |items: &[Item], places: &Places, moved, at, x| {
            super::dropped(items, places, &marks, moved, at, x)
        };

        // Before everything, it can't wait for anything any more.
        let first = dropped(&items, &places, 2, (0, 0), 0.0);
        assert_eq!(first.order, ["c", "a", "b"]);
        assert!(first.after.is_empty() && first.start_at.is_none() && first.rows.is_empty());

        let middle = places.left(2) + CLIP.x / 2.0;
        let same = dropped(&items, &places, 2, (0, 0), middle);
        assert_eq!(same.after, ["b"]);

        // Straight down to the other agent it is the first one there.
        let other = dropped(&items, &places, 2, (1, 0), middle);
        assert!(other.after.is_empty());
        assert_eq!(other.order, ["c", "late"]);
        assert_eq!(other.rows["c"], 0);

        let end = places.left(3) + CLIP.x;
        let last = dropped(&items, &places, 0, (1, 0), end);
        assert_eq!(last.order, ["late", "a"]);
        assert_eq!(last.start_at, Some(night));

        // In a row below, the rows of all others stay what a person sees.
        let below = dropped(&items, &places, 1, (0, 1), middle);
        assert_eq!(below.order, ["b"]);
        let rows = [("a", 0), ("b", 1), ("c", 0)].map(|(id, row)| (id.to_owned(), row));
        assert_eq!(below.rows, BTreeMap::from(rows));
    }

    /// Checks that a clip stands below the one in whose column it is dropped, and only if the order of its
    /// row doesn't already say when it starts.
    #[test]
    fn columns_decide_what_a_clip_stands_below() {
        let mut free = item("free", 0, &[]);
        free.row = Some(1);
        let items = [
            item("a", 0, &[]),
            item("b", 0, &[]),
            item("c", 0, &[]),
            item("d", 0, &["c"]),
            free,
            item("e", 0, &[]),
        ];
        let places = arranged(&items);
        assert_eq!(places.columns, [0, 1, 2, 3, 0, 4]);
        let marks = BTreeSet::new();
        let below = |moved, at, column| {
            let x = places.left(column) + CLIP.x / 2.0;
            super::dropped(&items, &places, &marks, moved, at, x).beside
        };
        assert_eq!(below(5, (1, 0), 2).as_deref(), Some("c"));
        assert_eq!(below(5, (0, 2), 3).as_deref(), Some("d"));
        // The first column and the one right behind another clip need nothing.
        assert_eq!(below(5, (1, 0), 0), None);
        assert_eq!(below(5, (0, 1), 1), None);
        assert_eq!(below(5, (0, 1), 2).as_deref(), Some("c"));
        // It can't wait for what waits for it, so the one before that decides.
        assert_eq!(below(2, (1, 0), 3).as_deref(), Some("b"));

        // What stands below another clip keeps its column, and nothing passes it in its row.
        let mut under = item("under", 1, &[]);
        under.beside = Some("c".to_owned());
        let all = [&items[..], &[under, item("last", 1, &[])]].concat();
        assert_eq!(arranged(&all).columns, [0, 1, 2, 3, 0, 4, 2, 3]);
        // Even a circle has to end.
        let mut one = item("one", 0, &[]);
        one.beside = Some("two".to_owned());
        let mut two = item("two", 1, &[]);
        two.beside = Some("one".to_owned());
        assert_eq!(arranged(&[one, two]).columns.len(), 2);
    }

    /// Checks that there is room before and behind every time, also if nothing waits for it.
    #[test]
    fn times_have_room_around_them() {
        let time = |hour: u8| -> Timestamp { format!("2026-12-24T{hour}:00:00Z").parse().unwrap() };
        let mut late = item("late", 0, &[]);
        late.start_at = Some(time(23));
        let items = [late];
        let marks = BTreeSet::from([time(21), time(22)]);
        let places = arrange(&items, 1, &marks);
        assert_eq!((places.now, places.columns[0]), (0, 3));
        assert_eq!(places.times, [(1, time(21)), (2, time(22)), (3, time(23))]);
        let at = |column| {
            let x = places.left(column) + CLIP.x / 2.0;
            dropped(&items, &places, &marks, 0, (0, 0), x).start_at
        };
        assert_eq!(
            [at(0), at(1), at(2)],
            [None, Some(time(21)), Some(time(22))]
        );
    }

    /// Checks that clips that run at the same time stand below each other and rows stay in order.
    #[test]
    fn parallel_clips_share_a_column() {
        let mut second = item("second", 0, &[]);
        second.row = Some(4);
        let mut third = item("third", 0, &[]);
        third.row = Some(4);
        let items = [
            beside("a", Stage::Active),
            beside("stuck", Stage::Started),
            item("queued", 0, &[]),
            second,
            third,
            item("other", 1, &[]),
        ];
        let places = arranged(&items);
        assert_eq!(places.now, 1);
        assert_eq!(places.rows, [2, 3, 0, 1, 1, 0]);
        assert_eq!(places.columns, [0, 0, 1, 1, 2, 1]);
        assert_eq!(places.heights, [4, 1]);
        assert_eq!(places.at(ABOVE), (0, 0));
        assert_eq!(places.at(ABOVE + ROW), (0, 1));
        assert_eq!(places.at(places.top(1) - 5.0), (0, 4));
        assert_eq!(places.at(places.top(1) + ABOVE), (1, 0));
    }

    /// Checks that what is over stands in front of what runs, and below each other if it overlapped.
    #[test]
    fn history_is_on_the_left() {
        let time = |minute: i64| Timestamp::from_second(60 * minute).unwrap();
        let over = |run: &str, from, to| Item {
            time: Some((time(from), time(to))),
            ..beside(run, Stage::Over)
        };
        let items = [
            over("last", 20, 30),
            over("first", 0, 5),
            over("beside", 2, 9),
            beside("works", Stage::Active),
            item("next", 0, &[]),
        ];
        let places = arranged(&items);
        assert_eq!(places.now, 3);
        assert_eq!(places.columns, [1, 0, 0, 2, 3]);
        assert_eq!(places.rows, [0, 0, 1, 1, 0]);
    }

    /// Checks that a circle doesn't hang the window.
    #[test]
    fn circles_end() {
        let items = [item("a", 0, &["b"]), item("b", 1, &["a"])];
        assert_eq!(arranged(&items).columns.len(), 2);
    }
}
