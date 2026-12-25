//! The timeline: one lane per agent, one clip per handoff, in the order in which they start.
//!
//! It shows an order and not a scale, since nobody knows how long an agent will take. What is over
//! stands left of the line for now. The clips of one row take turns, and rows run at the same time.

use super::mentions::quoted;
use super::needs::Need;
use super::project::{color_of, step_of};
use super::{Command, Dashboard, Mood, Notice, current_task, duration, moment, name_of, theme};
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
    /// To pick what comes before this run.
    Pick(&'a str),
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
    /// The first column of what hasn't started.
    now: usize,
    /// The first column after each time.
    times: Vec<(usize, Timestamp)>,
}

impl Places {
    /// Returns the upper edge of `lane` below the times, or the lower edge of the last one.
    fn top(&self, lane: usize) -> f32 {
        let above = self.heights.iter().take(lane);
        above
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

/// Returns the latest of the times that `item` and everything before it wait for.
fn waits_until(items: &[Item], item: &Item, depth: usize) -> Option<Timestamp> {
    let earlier = items.iter().filter(|other| item.after.contains(&other.run));
    // The scheduler refuses circles, but nothing here may depend on that.
    let inner = earlier.filter_map(|other| {
        let deeper = depth.checked_sub(1)?;
        waits_until(items, other, deeper)
    });
    inner.chain(item.start_at).max()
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
    for (index, item) in waiting {
        let time = waits_until(items, item, items.len());
        groups.entry(time).or_default().push(index);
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
            let waits = |item: &Item| {
                let mut others = open.iter().map(|other| &items[*other]);
                others.any(|other| item.after.contains(&other.run))
            };
            let ready = open.iter().position(|index| !waits(&items[*index]));
            let index = open.remove(ready.unwrap_or(0));
            let earlier = items.iter().zip(&places.columns);
            let earlier = earlier.filter(|(other, _)| items[index].after.contains(&other.run));
            let after = earlier.map(|(_, column)| column + 1).max().unwrap_or(0);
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

/// Returns the place that `moved` gets when its middle is dropped at `x` in this lane and row.
///
/// The place says everything. So in another row it no longer waits for what it was planned after.
fn dropped(
    items: &[Item],
    places: &Places,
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
    Arrangement {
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
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let top = Margin {
                    bottom: 8,
                    ..Margin::symmetric(44, 32)
                };
                Frame::new()
                    .inner_margin(top)
                    .show(ui, |ui| self.show_header(ui, project, needs));
                let picking = self.picking.clone();
                let mode = picking.as_deref().map_or(Use::Plan, Use::Pick);
                match self.show_lanes(ui, project, mode, now) {
                    Some(Click::Clip(id)) => match &picking {
                        Some(run) => self.pick(run, id),
                        None if self.selected.as_ref() == Some(&id) => self.selected = None,
                        None => self.select(&id),
                    },
                    Some(Click::Drop(id, provider, place)) => self.move_clip(id, provider, place),
                    Some(Click::Time(time)) => self.open_time(project, Some(time)),
                    Some(Click::NewTime) => self.open_time(project, None),
                    None => {}
                }
                let below = Frame::new().inner_margin(Margin::symmetric(44, 20));
                below.show(ui, |ui| self.show_below(ui, project, now));
            });
        });
    }

    /// Draws what is below the timeline of `project`.
    fn show_below(&mut self, ui: &mut Ui, project: &str, now: Timestamp) {
        if let Some(id) = self.picking.clone() {
            self.show_picking(ui, &id);
            return;
        }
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
            "Drag it to the row below to run it at the same time.",
            "Drag it past a time to make it wait until then.",
        ] {
            ui.label(theme::strong(text, 17.0));
        }
    }

    /// Draws the question what comes before the run called `id`, whose answers are clips.
    fn show_picking(&mut self, ui: &mut Ui, id: &str) {
        let Some(run) = self.state.runs.get(id).filter(|run| !run.has_started()) else {
            self.picking = None;
            return;
        };
        let names = run.after.iter().map(|id| quoted(&self.title_of(id)));
        let names: Vec<String> = names.collect();
        let title = format!("What has to be done before {}?", quoted(&run.title));
        theme::title(ui, title, 26.0);
        let text = if names.is_empty() {
            "Click the handoffs that come first.".to_owned()
        } else {
            format!("It starts once {} is done.", names.join(" and "))
        };
        theme::note(ui, text);
        ui.add_space(8.0);
        if theme::action(ui, "Done").clicked() {
            self.picking = None;
        }
    }

    /// Lets `run` start after `other`, or no longer.
    fn pick(&mut self, run: &str, other: String) {
        let Some(known) = self.state.runs.get(run).filter(|_| other != run) else {
            return;
        };
        let mut place = kept(known);
        match place.after.iter().position(|id| *id == other) {
            Some(index) => drop(place.after.remove(index)),
            None => place.after.push(other),
        }
        self.command(Command::Change(vec![Request::Arrange {
            run: run.to_owned(),
            provider: None,
            place,
        }]));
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
        self.command(Command::Change(vec![Request::Arrange {
            run: id,
            provider: Some(provider),
            place,
        }]));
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
        let places = arrange(&items, lanes.len(), &BTreeSet::new());
        let last = places.columns.iter().max().map_or(0, |last| last + 1);
        let end = places.left(last) + CLIP.x / 2.0;
        let mut place = dropped(&items, &places, items.len() - 1, (lane, 0), end);
        // Being the last one is no reason to wait for the time of another one.
        place.start_at = None;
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
        let places = arrange(&items, lanes.len(), &self.marks(project, now));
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
        if !matches!(mode, Use::Pick(_)) && self.is_online() {
            let corner = Rect::from_min_size(all.min, vec2(HEADS, TOP));
            let builder = UiBuilder::new().max_rect(corner.shrink2(vec2(24.0, 8.0)));
            ui.scope_builder(builder, |ui| {
                let hint = "Adds a line for a time. Handoffs behind it wait until then.";
                if theme::link(ui, "+ Time").on_hover_text(hint).clicked() {
                    click = Some(Click::NewTime);
                }
            });
        }
        let inside = Rect::from_min_max(pos2(all.left() + HEADS, all.top()), all.max);
        let pad = (inside.width() * CENTER - places.line(places.now)).max(0.0);
        let line = pad + places.line(places.now);
        self.follow(project, line, line - inside.width() * CENTER);
        self.scroll_to_wanted(&items, &places, pad, inside.width());
        let columns = places.columns.iter().max().map_or(0, |last| last + 1);
        let columns = places
            .times
            .iter()
            .map(|(first, _)| first + 1)
            .fold(columns, usize::max);
        let width = pad + places.left(columns) + GAP;
        // The line for now can always come to its usual place.
        let width = width.max(line + inside.width() * (1.0 - CENTER));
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
                area = area.horizontal_scroll_offset(wanted.max(0.0));
            }
            let shown = area.show(ui, |ui| {
                let (area, back) = ui.allocate_exact_size(vec2(width, height), Sense::drag());
                if back.dragged() {
                    self.scroll.wanted = Some(self.scroll.offset - back.drag_delta().x);
                }
                let area = Rect::from_min_max(area.min + vec2(pad, 0.0), area.max);
                let time = paint_times(ui, &places, area, now, !matches!(mode, Use::Pick(_)));
                let clip = self.show_clips(ui, &items, &places, &lanes, area, mode);
                clip.or(time.map(Click::Time))
            });
            self.scroll.offset = shown.state.clamped_offset().x;
            shown.inner
        });
        click.or(found.inner)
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
        places: &Places,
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
        let picked: Vec<String> = match mode {
            Use::Pick(id) => self
                .state
                .runs
                .get(id)
                .map_or_else(Vec::new, |run| run.after.clone()),
            Use::Plan | Use::Place(_) => Vec::new(),
        };
        let mut click = None;
        let mut lifted = None;
        for (index, (item, rect)) in items.iter().zip(&rects).enumerate() {
            let own = match mode {
                Use::Plan => false,
                Use::Place(_) => item.run.is_empty(),
                Use::Pick(id) => item.run == id,
            };
            let sense = match mode {
                Use::Plan if item.stage == Stage::Waiting && self.is_online() => {
                    Sense::click_and_drag()
                }
                Use::Place(_) if own => Sense::drag(),
                Use::Place(_) => Sense::hover(),
                Use::Pick(_) if own || item.stage == Stage::Over => Sense::hover(),
                Use::Plan | Use::Pick(_) => Sense::click(),
            };
            let picked = picked.contains(&item.run);
            let selected = matches!(mode, Use::Plan) && self.selected.as_ref() == Some(&item.run);
            let chosen = picked || selected;
            let response = ui.interact(*rect, ui.scope_id().with(("clip", &item.run)), sense);
            response.widget_info(|| {
                let role = egui::Role::Button;
                egui::WidgetInfo::selected(role, sense != Sense::hover(), chosen, &item.title)
            });
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.set_description(item.text.clone());
            });
            let look = Look {
                color: color_of(&lanes[item.lane]),
                own,
                picked,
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
                if response.drag_stopped() {
                    let place = dropped(items, places, index, at, middle.x);
                    let lane = lanes[at.0].clone();
                    click = Some(Click::Drop(item.run.clone(), lane, place));
                }
                self.scroll_at_edge(ui, shifted);
                lifted = Some((index, shifted, look, at, middle.x));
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
        if let Some((index, rect, look, at, x)) = lifted {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            paint_target(ui, items, places, index, area, (at, x));
            paint_clip(ui, &items[index], rect, &look);
        }
        click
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
        ..Arrangement::default()
    }
}

/// How a clip looks.
#[derive(Debug, Clone, Copy)]
struct Look {
    /// The color of its agent.
    color: Color32,
    /// Whether everything is about this one now.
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
    let (fill, edge, color) = match (look.own, look.picked, item.stage) {
        (true, ..) => (theme::DEEP, theme::YELLOW, theme::PAPER),
        (_, true, _) => (theme::YELLOW, theme::YELLOW, theme::INK),
        (_, _, Stage::Over) => (theme::VIOLET, theme::VIOLET, theme::PAPER),
        (_, _, Stage::Started | Stage::Active) => (look.color, look.color, theme::INK),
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

/// Paints where the clip at `index` would go if it was dropped in this lane and row with its middle at
/// this distance from the left.
fn paint_target(
    ui: &Ui,
    items: &[Item],
    places: &Places,
    index: usize,
    area: Rect,
    (at, x): ((usize, usize), f32),
) {
    let painter = ui.painter();
    let top = area.top() + TOP + places.top(at.0) + ABOVE + ROW * at.1 as f32;
    if at.1 == places.heights[at.0] {
        let bottom = area.top() + TOP + places.top(at.0 + 1);
        let strip = Rect::from_x_y_ranges(area.x_range(), top - 4.0..=bottom - 6.0);
        painter.rect_filled(strip, 0.0, theme::YELLOW.gamma_multiply(0.25));
        let left = ui.clip_rect().left().max(area.left()) + 16.0;
        painter.text(
            pos2(left, strip.center().y),
            Align2::LEFT_CENTER,
            "Runs at the same time",
            theme::strong_font(15.0),
            theme::PAPER,
        );
        return;
    }
    let x = area.left() + gap(items, places, index, at, x);
    let bar = Rect::from_center_size(pos2(x, top + CLIP.y / 2.0), vec2(6.0, CLIP.y));
    painter.rect_filled(bar, 3.0, theme::YELLOW);
}

/// Paints the lines for now and for every time that something waits for. Returns the time whose flag was
/// clicked, if that is `possible`.
fn paint_times(
    ui: &Ui,
    places: &Places,
    area: Rect,
    now: Timestamp,
    possible: bool,
) -> Option<Timestamp> {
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
    line(places.now, "Now".to_owned(), theme::PAPER);
    let mut clicked = None;
    for (column, time) in &places.times {
        let text = moment(*time, now);
        let flag = line(*column, text.clone(), theme::LILAC);
        if !possible {
            continue;
        }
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
            dropped(&items, &places, 0, (0, 0), x).start_at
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
