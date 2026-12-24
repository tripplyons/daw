//! The note canvas: drawing keys and notes, and turning mouse input into
//! piano roll messages.

use daw_engine::song::PlayMode;
use daw_model::{ChannelId, Note};
use daw_model::time::Ticks;
use crate::input::Modifiers;
use crate::ui::canvas::{self, Frame, mouse};
use crate::input::{Point, Rectangle, Size};
use rune::Color;

use super::{Message, State, notes};
use crate::app::{App, Message as AppMessage};
use crate::panels::timeline::{self, Edge, Pick, RULER_HEIGHT, Wheel};
use crate::theme;

pub const KEYS_WIDTH: f32 = 40.0;
const EDGE: f32 = 5.0;
/// Height of the velocity lane at the bottom of the roll.
const LANE: f32 = 56.0;
/// The roll shows the velocity lane only when it is at least this tall.
const LANE_MIN_HEIGHT: f32 = 220.0;

pub(super) struct Roll<'a> {
    pub(super) app: &'a App,
    #[allow(dead_code)]
    pub(super) focused: bool,
}

#[derive(Debug, Clone, Copy)]
enum Drag {
    Notes { tick: f64, key: i32 },
    Draw { start: Ticks, down_x: f32, sizing: bool },
    /// From a tick and a row, so the corner stays put while the view scrolls.
    Box { from: (f64, f32), to: Point, additive: bool },
    /// Moving the pattern end in the ruler.
    End,
    /// Moving the start marker in the ruler; it is set on release.
    Seek { tick: f64 },
    /// Painting velocities in the velocity lane, from the last point painted.
    Velocity { last: (f64, f32) },
    /// Playing and selecting keys along the keyboard, from the pressed key.
    Keys { from: i32, last: i32, additive: bool },
}

#[derive(Debug, Default)]
pub struct CanvasState {
    drag: Option<Drag>,
    modifiers: Modifiers,
}

fn is_black(key: i32) -> bool {
    matches!(key.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

fn key_name(key: i32) -> String {
    crate::cli::parse::key_name(key.clamp(0, 127) as u8)
}

/// Linear gray from an sRGB level, for the keyboard.
const fn gray(linear: f32) -> Color {
    Color { r: linear, g: linear, b: linear, a: 1.0 }
}

const WHITE_KEY: Color = gray(0.50);
const WHITE_KEY_HOVER: Color = gray(0.78);
const BLACK_KEY: Color = gray(0.012);
const BLACK_KEY_HOVER: Color = gray(0.065);
const KEY_TEXT: Color = gray(0.085);

impl Roll<'_> {
    fn state(&self) -> &State {
        &self.app.piano_roll
    }

    fn key_at(&self, y: f32) -> i32 {
        self.state().top_key - ((y - RULER_HEIGHT) / self.state().key_height).floor() as i32
    }

    fn key_y(&self, key: i32) -> f32 {
        self.row_y((127 - key) as f32)
    }

    /// A height as keys below the highest one, and back.
    fn row_at(&self, y: f32) -> f32 {
        (127 - self.state().top_key) as f32 + (y - RULER_HEIGHT) / self.state().key_height
    }

    fn row_y(&self, row: f32) -> f32 {
        RULER_HEIGHT + (row - (127 - self.state().top_key) as f32) * self.state().key_height
    }

    fn tick_at(&self, x: f32) -> f64 {
        self.state().time.tick(x - KEYS_WIDTH)
    }

    fn marker_tick(&self, tick: f64) -> Ticks {
        timeline::marker_tick(tick, self.app.project.grid, self.app.project.signature)
    }

    fn placement(&self, p: Point, modifiers: Modifiers) -> Note {
        let project = &self.app.project;
        let start = timeline::placement_tick(self.tick_at(p.x), project.grid, project.signature, modifiers);
        Note { start, length: self.state().length, key: self.key_at(p.y).clamp(0, 127) as u8, velocity: 0.8 }
    }

    fn note_rect(&self, note: &Note) -> Rectangle {
        let view = self.state().time;
        let x = KEYS_WIDTH + view.x(note.start as f64);
        let width = (view.x(note.end() as f64) - view.x(note.start as f64)).max(3.0);
        Rectangle { x, y: self.key_y(i32::from(note.key)), width, height: self.state().key_height }
    }

    /// Whether `x` is on the pattern end handle in the ruler.
    fn near_end(&self, x: f32) -> bool {
        let Some(pattern) = self.app.project.pattern(self.app.selected_pattern) else { return false };
        (KEYS_WIDTH + self.state().time.x(pattern.length as f64) - x).abs() <= EDGE + 1.0
    }

    /// The channel of the other channel's note under `p`, while ghosts show.
    fn ghost_at(&self, p: Point) -> Option<ChannelId> {
        if !self.state().ghosts { return None; }
        let pattern = self.app.project.pattern(self.app.selected_pattern)?;
        pattern.lanes.iter().filter(|l| Some(l.channel) != self.app.selected_channel).find_map(|lane| {
            lane.notes.iter().any(|n| self.note_rect(n).contains(p)).then_some(lane.channel)
        })
    }

    /// Top of the velocity lane, if the roll is tall enough to show it.
    fn lane_top(height: f32) -> Option<f32> {
        (height >= LANE_MIN_HEIGHT).then_some(height - LANE)
    }

    /// The tick and velocity a point in the lane stands for.
    fn velocity_at(&self, p: Point, height: f32) -> (f64, f32) {
        (self.tick_at(p.x), ((height - 4.0 - p.y) / (LANE - 10.0)).clamp(0.01, 1.0))
    }

    /// The note under `p`, and the edge when `p` is on one. Only notes wide
    /// enough to also grab in the middle have a start edge.
    fn hit(&self, p: Point) -> Option<(usize, Option<Edge>)> {
        notes(self.app).iter().enumerate().rev().find_map(|(i, n)| {
            let r = self.note_rect(n);
            let edge = if p.x > r.x + r.width - EDGE && r.width > EDGE * 2.0 {
                Some(Edge::End)
            } else if p.x < r.x + EDGE && r.width >= EDGE * 4.0 {
                Some(Edge::Start)
            } else {
                None
            };
            r.contains(p).then_some((i, edge))
        })
    }
}

/// Leave the viewport alone if any note is visible. Otherwise bring the
/// first note into view (for example when switching from bass to keys).
pub(super) fn reveal_notes(app: &mut App) {
    let Some(size) = app.ui.sizes.borrow().get("piano-roll").copied() else { return };
    let roll = Roll { app, focused: true };
    let bottom = Roll::lane_top(size.height).unwrap_or(size.height);
    let lane = notes(app);
    let Some(first) = lane.first().copied() else { return };
    if lane.iter().any(|n| {
        let r = roll.note_rect(n);
        r.x < size.width && r.x + r.width > KEYS_WIDTH && r.y < bottom && r.y >= RULER_HEIGHT
    }) { return; }
    let r = roll.note_rect(&first);
    let state = &mut app.piano_roll;
    if r.y >= bottom || r.y < RULER_HEIGHT {
        let rows = ((bottom - RULER_HEIGHT) / state.key_height).max(1.0) as i32;
        state.top_key = (i32::from(first.key) + rows / 2).min(127);
    }
    if r.x >= size.width || r.x + r.width <= KEYS_WIDTH {
        state.time.scroll = (first.start as f64 - state.time.ticks(24.0)).max(0.0);
    }
}

impl canvas::Program for Roll<'_> {
    type State = CanvasState;

    fn update(&self, state: &mut CanvasState, event: &canvas::Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<canvas::Action> {
        use crate::input::Event as KeyEvent;
        use crate::ui::canvas::mouse::{Button, Event as MouseEvent};
        let publish = |m: Message| Some(canvas::Action::publish(AppMessage::from(m)).and_capture());
        match event {
            canvas::Event::Keyboard(KeyEvent::ModifiersChanged(m)) => {
                state.modifiers = *m;
                None
            }
            canvas::Event::Mouse(MouseEvent::ButtonPressed(button)) => {
                let p = cursor.position_in(bounds)?;
                if p.y < RULER_HEIGHT {
                    if p.x < KEYS_WIDTH || *button != Button::Left {
                        return None;
                    }
                    if self.near_end(p.x) {
                        state.drag = Some(Drag::End);
                        return publish(Message::PatternEnd(self.tick_at(p.x)));
                    }
                    state.drag = Some(Drag::Seek { tick: self.tick_at(p.x) });
                    return Some(canvas::Action::request_redraw().and_capture());
                }
                if let Some(top) = Self::lane_top(bounds.height)
                    && p.y >= top
                {
                    if p.x < KEYS_WIDTH || *button != Button::Left { return Some(canvas::Action::capture()); }
                    let (tick, value) = self.velocity_at(p, bounds.height);
                    state.drag = Some(Drag::Velocity { last: (tick, value) });
                    return publish(Message::PaintVelocity { from: None, tick, value });
                }
                let key = self.key_at(p.y).clamp(0, 127);
                let modifiers = state.modifiers;
                if p.x < KEYS_WIDTH {
                    if *button != Button::Left { return Some(canvas::Action::capture()); }
                    let additive = modifiers.command() || modifiers.shift();
                    state.drag = Some(Drag::Keys { from: key, last: key, additive });
                    return publish(Message::Keys { from: key, key, additive, begin: true });
                }
                let tick = self.tick_at(p.x);
                match (button, self.hit(p)) {
                    (Button::Left, Some((index, edge))) => {
                        state.drag = Some(Drag::Notes { tick, key });
                        publish(Message::Begin { index, edge, pick: Pick::from_modifiers(modifiers, edge.is_some()) })
                    }
                    (Button::Left, None) if timeline::box_select(modifiers) => {
                        state.drag = Some(Drag::Box { from: (tick, self.row_at(p.y)), to: p, additive: modifiers.shift() });
                        Some(canvas::Action::request_redraw().and_capture())
                    }
                    (Button::Left, None) if !modifiers.shift() && let Some(channel) = self.ghost_at(p) => publish(Message::Channel(channel)),
                    (Button::Left, None) => {
                        let Note { start, key, .. } = self.placement(p, modifiers);
                        state.drag = Some(Drag::Draw { start, down_x: p.x, sizing: false });
                        publish(Message::Add { start, key })
                    }
                    (Button::Right, Some((index, _))) => publish(Message::Delete(index)),
                    (Button::Right, None) => Some(canvas::Action::capture()),
                }
            }
            canvas::Event::Mouse(MouseEvent::CursorMoved { .. }) => {
                let p = cursor.position_from(bounds.position())?;
                match state.drag.as_mut()? {
                    Drag::Draw { start, down_x, sizing } => {
                        // A small wobble during a click keeps the preset duration.
                        if !*sizing && p.x - *down_x < 3.0 { return Some(canvas::Action::capture()); }
                        *sizing = true;
                        let project = &self.app.project;
                        let bypass = timeline::snap_bypass(state.modifiers);
                        let min = project.grid.step(project.signature).filter(|_| !bypass).unwrap_or(1);
                        let span = self.tick_at(p.x) - *start as f64;
                        let length = timeline::snap_delta(span, project.grid, project.signature, bypass).max(min as i64);
                        publish(Message::Draw(length as Ticks))
                    }
                    Drag::Notes { tick, key } => publish(Message::Drag {
                        ticks: self.tick_at(p.x) - *tick,
                        keys: self.key_at(p.y) - *key,
                        bypass: timeline::snap_bypass(state.modifiers),
                    }),
                    Drag::Keys { from, last, additive } => {
                        let key = self.key_at(p.y).clamp(0, 127);
                        if key == *last { return Some(canvas::Action::capture()); }
                        *last = key;
                        publish(Message::Keys { from: *from, key, additive: *additive, begin: false })
                    }
                    Drag::Box { to, .. } => {
                        *to = p;
                        Some(canvas::Action::request_redraw())
                    }
                    Drag::End => publish(Message::PatternEnd(self.tick_at(p.x))),
                    Drag::Seek { tick } => {
                        *tick = self.tick_at(p.x);
                        Some(canvas::Action::request_redraw())
                    }
                    Drag::Velocity { last } => {
                        let (tick, value) = self.velocity_at(p, bounds.height);
                        let from = Some(std::mem::replace(last, (tick, value)));
                        publish(Message::PaintVelocity { from, tick, value })
                    }
                }
            }
            canvas::Event::Mouse(MouseEvent::ButtonReleased(_)) => match state.drag.take()? {
                Drag::Notes { .. } | Drag::Draw { .. } => publish(Message::End),
                Drag::End => Some(canvas::Action::publish(AppMessage::EndEdit).and_capture()),
                Drag::Seek { tick } => publish(Message::Seek(tick)),
                Drag::Velocity { .. } => Some(canvas::Action::publish(AppMessage::EndEdit).and_capture()),
                Drag::Keys { .. } => publish(Message::KeysReleased),
                Drag::Box { from, to, additive } => publish(Message::BoxSelect {
                    from: (from.0, 127 - from.1.floor() as i32),
                    to: (self.tick_at(to.x), self.key_at(to.y)),
                    additive,
                }),
            },
            canvas::Event::Mouse(MouseEvent::Cancelled) => match state.drag.take()? {
                Drag::Notes { .. } | Drag::Draw { .. } => publish(Message::Cancel),
                Drag::End | Drag::Velocity { .. } => Some(canvas::Action::publish(AppMessage::CancelEdit)),
                Drag::Keys { .. } => publish(Message::KeysReleased),
                Drag::Seek { .. } | Drag::Box { .. } => Some(canvas::Action::request_redraw()),
            },
            canvas::Event::Mouse(MouseEvent::WheelScrolled { delta }) => {
                let p = cursor.position_in(bounds)?;
                match Wheel::from_event(self.state().time, *delta, state.modifiers, p.x - KEYS_WIDTH) {
                    Wheel::Time(view) => publish(Message::View(view)),
                    Wheel::Vertical(steps) => publish(Message::ScrollKeys((steps * 3.0).round() as i32)),
                    Wheel::Height(steps) => publish(Message::ZoomKeys { steps, y: p.y }),
                    Wheel::Alternate(steps) => {
                        let (index, _) = self.hit(p)?;
                        publish(Message::Velocity(index, steps * 0.05))
                    }
                }
            }
            _ => None,
        }
    }

    fn draw(&self, state: &CanvasState, frame: &mut Frame, bounds: Rectangle, cursor: mouse::Cursor) {
        let app = self.app;
        let roll = self.state();
        let size = bounds.size();
        let area = Size::new(size.width - KEYS_WIDTH, size.height - RULER_HEIGHT);
        let kh = roll.key_height;
        let bottom_key = self.key_at(size.height) - 1;

        // The key under the cursor, lit across the grid and on the keyboard.
        let lane = Self::lane_top(size.height).unwrap_or(f32::INFINITY);
        let hovered = cursor
            .position_in(bounds)
            .filter(|p| p.y >= RULER_HEIGHT && p.y < lane && state.drag.is_none_or(|d| matches!(d, Drag::Keys { .. })))
            .map(|p| self.key_at(p.y));

        // Key rows.
        for key in bottom_key.max(0)..=roll.top_key.min(127) {
            let y = self.key_y(key);
            if is_black(key) {
                frame.fill_rectangle(Point::new(KEYS_WIDTH, y), Size::new(area.width, kh), theme::mix(theme::SURFACE, Color::BLACK, 0.3));
            }
            if key % 12 == 0 {
                frame.fill_rectangle(Point::new(KEYS_WIDTH, y + kh - 1.0), Size::new(area.width, 1.0), theme::GRID_STRONG);
            }
            if hovered == Some(key) {
                frame.fill_rectangle(Point::new(KEYS_WIDTH, y), Size::new(area.width, kh), Color { a: 0.05, ..theme::BRIGHT });
            }
        }
        timeline::draw_grid(frame, roll.time, KEYS_WIDTH, RULER_HEIGHT, area, app.project.signature, app.project.grid);

        // Pattern end.
        if let Some(pattern) = app.project.pattern(app.selected_pattern) {
            let x = (KEYS_WIDTH + roll.time.x(pattern.length as f64)).max(KEYS_WIDTH);
            if x < size.width {
                frame.fill_rectangle(Point::new(x, RULER_HEIGHT), Size::new(size.width - x, area.height), Color { a: 0.45, ..Color::BLACK });
            }
        }

        // Other channels, dimmed in their own colors, for context. The
        // hovered one is brighter and named.
        let point = cursor.position_in(bounds).filter(|p| {
            state.drag.is_none() && !timeline::box_select(app.ui.modifiers) && p.x >= KEYS_WIDTH
                && p.y >= RULER_HEIGHT && p.y < lane && self.hit(*p).is_none()
        });
        let hovered_ghost = point.filter(|_| !app.ui.modifiers.shift()).and_then(|p| self.ghost_at(p));
        if roll.ghosts && let Some(pattern) = app.project.pattern(app.selected_pattern) {
            for lane in pattern.lanes.iter().filter(|l| Some(l.channel) != app.selected_channel) {
                let amount = if hovered_ghost == Some(lane.channel) { 0.45 } else { 0.22 };
                let ghost = theme::mix(theme::BG, theme::rgb(app.project.channel_color(lane.channel)), amount);
                for note in &lane.notes {
                    let r = self.note_rect(note);
                    frame.round_rectangle(Point::new(r.x, r.y + 1.0), Size::new(r.width - 1.0, r.height - 2.0), 2.0, ghost);
                }
            }
        }

        let channel_color = app.selected_channel.map_or(theme::FILL, |c| theme::rgb(app.project.channel_color(c)));
        if let Some(p) = point && hovered_ghost.is_none() {
            let note = self.placement(p, app.ui.modifiers);
            let r = self.note_rect(&note);
            timeline::preview(frame, Point::new(r.x, r.y + 1.0), Size::new(r.width - 1.0, r.height - 2.0), channel_color);
        }
        for (index, note) in notes(app).iter().enumerate() {
            let r = self.note_rect(note);
            if r.x + r.width < KEYS_WIDTH {
                continue;
            }
            // The channel's color; brightness follows velocity.
            let color = if roll.selected.contains(&index) {
                theme::SELECTED
            } else {
                theme::mix(theme::BG, channel_color, 0.35 + 0.65 * note.velocity)
            };
            frame.round_rectangle(Point::new(r.x, r.y + 1.0), Size::new(r.width - 1.0, r.height - 1.0), 3.0, color);
        }

        if let Some(Drag::Box { from, to, .. }) = state.drag {
            timeline::draw_box(frame, Point::new(KEYS_WIDTH + roll.time.x(from.0), self.row_y(from.1)), to);
        }

        if let (Some(channel), Some(p)) = (hovered_ghost, point)
            && let Some(channel) = app.project.channel(channel)
        {
            let name = format!("{}: click to edit · Shift-click to layer", channel.name);
            let width = name.chars().count() as f32 * 6.4 + 10.0;
            let at = Point::new((p.x + 12.0).min(size.width - width).max(KEYS_WIDTH), (p.y - 22.0).max(RULER_HEIGHT));
            frame.round_rectangle(at, Size::new(width, 18.0), 4.0, theme::POPOVER);
            timeline::label(frame, name, Point::new(at.x + 5.0, at.y + 2.0), theme::BRIGHT);
        }

        // Keyboard: light white keys with short black keys over them, a line
        // where two white keys meet, C names, and the hovered key's name.
        frame.fill_rectangle(Point::new(0.0, RULER_HEIGHT), Size::new(KEYS_WIDTH, area.height), WHITE_KEY);
        for key in bottom_key.max(0)..=roll.top_key.min(127) {
            let y = self.key_y(key);
            let lit = hovered == Some(key);
            if is_black(key) {
                if lit { frame.fill_rectangle(Point::new(0.0, y), Size::new(KEYS_WIDTH, kh), WHITE_KEY_HOVER); }
                frame.fill_rectangle(Point::new(0.0, y), Size::new(KEYS_WIDTH * 0.6, kh), if lit { BLACK_KEY_HOVER } else { BLACK_KEY });
            } else {
                if lit { frame.fill_rectangle(Point::new(0.0, y), Size::new(KEYS_WIDTH, kh), WHITE_KEY_HOVER); }
                if key % 12 == 0 || key % 12 == 5 {
                    frame.fill_rectangle(Point::new(0.0, y + kh - 1.0), Size::new(KEYS_WIDTH, 1.0), BLACK_KEY);
                }
            }
            if key % 12 == 0 || lit {
                // Black key names sit on the black key.
                let (x, color) = if is_black(key) { (2.0, theme::BRIGHT) } else { (KEYS_WIDTH - 22.0, KEY_TEXT) };
                timeline::label(frame, key_name(key), Point::new(x, y + (kh - theme::SMALL) / 2.0 - 1.0), color);
            }
        }

        // Velocity lane: a stem and cap for each note of this channel, as tall
        // as its velocity. It covers the lowest rows of the roll.
        if let Some(top) = Self::lane_top(size.height) {
            frame.fill_rectangle(Point::new(0.0, top), Size::new(size.width, LANE), theme::HEADER);
            frame.fill_rectangle(Point::new(0.0, top), Size::new(size.width, 1.0), theme::LINE);
            timeline::label(frame, "Velocity", Point::new(6.0, top + 4.0), theme::TEXT_FAINT);
            for (index, note) in notes(app).iter().enumerate() {
                let x = self.note_rect(note).x;
                if x + 7.0 < KEYS_WIDTH || x > size.width { continue; }
                let height = note.velocity * (LANE - 10.0);
                let color = if roll.selected.contains(&index) { theme::BRIGHT } else { theme::mix(theme::HEADER, channel_color, 0.4 + 0.6 * note.velocity) };
                let base = size.height - 4.0;
                frame.fill_rectangle(Point::new(x, base - height), Size::new(2.0, height), color);
                frame.fill_rectangle(Point::new(x, base - height - 1.0), Size::new(7.0, 3.0), color);
            }
        }

        timeline::draw_ruler(frame, roll.time, KEYS_WIDTH, area.width, app.project.signature);
        // Pattern end handle in the ruler; drag it to change the length.
        if let Some(pattern) = app.project.pattern(app.selected_pattern) {
            let x = KEYS_WIDTH + roll.time.x(pattern.length as f64).round();
            if x >= KEYS_WIDTH && x < size.width {
                let lit = matches!(state.drag, Some(Drag::End)) || state.drag.is_none() && cursor.position_in(bounds).is_some_and(|p| p.y < RULER_HEIGHT && self.near_end(p.x));
                timeline::draw_end_handle(frame, x, lit);
            }
        }
        frame.fill_rectangle(Point::ORIGIN, Size::new(KEYS_WIDTH, RULER_HEIGHT), theme::HEADER);
        // While dragging in the ruler, the marker follows the pointer.
        let seeking = match state.drag {
            Some(Drag::Seek { tick }) => Some(self.marker_tick(tick) as f64),
            _ => None,
        };
        if let Some(tick) = seeking {
            timeline::draw_start_marker(frame, roll.time, KEYS_WIDTH, size.height, tick);
        }
        if app.mode == PlayMode::Pattern(app.selected_pattern) {
            // The start marker stays put; the playhead only moves away from it while playing.
            if seeking.is_none() {
                timeline::draw_start_marker(frame, roll.time, KEYS_WIDTH, size.height, app.pattern_start);
            }
            if app.playing {
                timeline::draw_playhead(frame, roll.time, KEYS_WIDTH, size.height, app.position);
            }
        }
    }

    fn mouse_interaction(&self, state: &CanvasState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        let Some(p) = cursor.position_in(bounds) else { return mouse::Interaction::default() };
        match (state.drag, self.hit(p)) {
            (Some(Drag::Notes { .. }), _) => mouse::Interaction::Grabbing,
            (Some(Drag::End | Drag::Draw { .. }), _) => mouse::Interaction::ResizingHorizontally,
            (Some(Drag::Velocity { .. }), _) => mouse::Interaction::ResizingVertically,
            _ if p.x >= KEYS_WIDTH && Self::lane_top(bounds.height).is_some_and(|top| p.y >= top) => mouse::Interaction::ResizingVertically,
            _ if p.y < RULER_HEIGHT && p.x >= KEYS_WIDTH && self.near_end(p.x) => mouse::Interaction::ResizingHorizontally,
            (_, Some((_, Some(_)))) => mouse::Interaction::ResizingHorizontally,
            (_, Some(_)) => mouse::Interaction::Grab,
            (None, None) if !self.app.ui.modifiers.shift() && self.ghost_at(p).is_some() => mouse::Interaction::Pointer,
            _ if p.x < KEYS_WIDTH && p.y >= RULER_HEIGHT => mouse::Interaction::Pointer,
            _ if p.x >= KEYS_WIDTH && p.y >= RULER_HEIGHT => mouse::Interaction::Crosshair,
            _ => mouse::Interaction::default(),
        }
    }

    fn axes(&self, bounds: Rectangle) -> [canvas::Axis; 2] {
        let roll = self.state();
        let bar = self.app.project.signature.ticks_per_bar();
        let length = self.app.project.pattern(self.app.selected_pattern).map_or(bar, |p| p.length);
        let bottom = Self::lane_top(bounds.height).unwrap_or(bounds.height);
        let (width, height) = (bounds.width - KEYS_WIDTH, bottom - RULER_HEIGHT);
        [
            // Some room past the end, to make the pattern longer.
            canvas::Axis::new(roll.time.scroll, roll.time.ticks(width.max(1.0)), (length + bar) as f64, KEYS_WIDTH, width, false),
            canvas::Axis::new(f64::from(127 - roll.top_key), f64::from((height / roll.key_height).max(1.0)), 128.0, RULER_HEIGHT, height, true),
        ]
    }

    fn show(&self, x: Option<f64>, y: Option<f64>) -> AppMessage {
        Message::Show { scroll: x, top: y }.into()
    }

    fn zoom(&self, steps: [f32; 2], at: Point, _: Rectangle) -> AppMessage {
        if steps[1] != 0.0 { return Message::ZoomKeys { steps: steps[1], y: at.y }.into(); }
        Message::View(self.state().time.zoom(steps[0], at.x - KEYS_WIDTH)).into()
    }

    fn fit(&self) -> AppMessage {
        Message::Fit.into()
    }

    fn edge_scroll(&self, state: &CanvasState) -> [bool; 2] {
        match state.drag {
            Some(Drag::Notes { .. } | Drag::Box { .. }) => [true, true],
            Some(Drag::Draw { .. } | Drag::End | Drag::Seek { .. } | Drag::Velocity { .. }) => [true, false],
            Some(Drag::Keys { .. }) => [false, true],
            None => [false, false],
        }
    }

    fn hint(&self, state: &CanvasState, bounds: Rectangle, cursor: mouse::Cursor) -> String {
        let command = timeline::COMMAND;
        if let Some(drag) = state.drag {
            return match drag {
                Drag::Notes { .. } => "Hold Alt to move off the grid · Escape puts it back",
                Drag::Draw { .. } => "Drag right to make the note longer · Alt ignores the grid · Escape cancels",
                Drag::Box { .. } => "Release to select the notes in the box · Escape cancels",
                Drag::End => "Drag to change the pattern length · Escape cancels",
                Drag::Seek { .. } => "Release to start playing the pattern here",
                Drag::Velocity { .. } => "Drag across notes to paint their velocity · Escape cancels",
                Drag::Keys { .. } => "Drag to select the notes on these keys",
            }.into();
        }
        let Some(p) = cursor.position_in(bounds) else { return String::new() };
        if p.y < RULER_HEIGHT {
            return if p.x < KEYS_WIDTH { String::new() }
                else if self.near_end(p.x) { "Drag to change the pattern length".into() }
                else { "Click to set where the pattern starts playing · Drag the line at the end to change the length".into() };
        }
        if Self::lane_top(bounds.height).is_some_and(|top| p.y >= top) {
            return "Drag across notes to paint their velocity".into();
        }
        if p.x < KEYS_WIDTH { return "Click to hear a key and select its notes · Drag to select a range of keys".into(); }
        let modifiers = self.app.ui.modifiers;
        match self.hit(p) {
            Some(_) if modifiers.command() => "Click to add the note to the selection or remove it".into(),
            Some(_) if modifiers.shift() && modifiers.alt() => "Scroll to change the velocity".into(),
            Some((_, None)) if modifiers.shift() => "Drag to copy the selected notes".into(),
            Some((_, Some(_))) => "Drag to change the length · Right-click to delete".into(),
            Some((_, None)) => "Drag to move · Shift+drag to copy · Right-click to delete · Arrow keys nudge".into(),
            None if modifiers.command() => "Drag to select notes".into(),
            None if !modifiers.shift() && self.ghost_at(p).is_some() => "Click to edit this channel · Shift+click to place a note over it".into(),
            None => format!("Click to place a note, drag to set its length · {command}+drag to select · Alt ignores the grid"),
        }
    }
}

/// How many keys show, once the roll has been laid out.
pub(super) fn rows(app: &App) -> Option<f32> {
    let size = app.ui.sizes.borrow().get("piano-roll").copied()?;
    let bottom = Roll::lane_top(size.height).unwrap_or(size.height);
    Some(((bottom - RULER_HEIGHT) / app.piano_roll.key_height).max(1.0))
}

/// Show the whole pattern, with this channel's notes in the middle.
pub(super) fn fit(app: &mut App) {
    let Some(size) = app.ui.sizes.borrow().get("piano-roll").copied() else { return };
    let Some(length) = app.project.pattern(app.selected_pattern).map(|p| p.length) else { return };
    // The end handle stays in reach.
    app.piano_roll.time = timeline::TimeView::fit(length as f64, size.width - KEYS_WIDTH - 12.0);
    let keys = notes(app).iter().map(|n| i32::from(n.key));
    if let (Some(low), Some(high), Some(rows)) = (keys.clone().min(), keys.max(), rows(app)) {
        app.piano_roll.top_key = ((low + high) / 2 + rows as i32 / 2).clamp((rows as i32 - 1).clamp(0, 127), 127);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::canvas::{Program, Status};
    use crate::ui::canvas::mouse::{Button, Cursor, Event as MouseEvent};

    const BOUNDS: Rectangle = Rectangle { x: 0.0, y: 0.0, width: 800.0, height: 500.0 };

    /// Press `button` at `p` with `modifiers`; returns the published message.
    fn press(app: &App, state: &mut CanvasState, button: Button, modifiers: Modifiers, p: Point) -> (Option<AppMessage>, Status) {
        let roll = Roll { app, focused: true };
        let _ = roll.update(state, &canvas::Event::Keyboard(crate::input::Event::ModifiersChanged(modifiers)), BOUNDS, Cursor::Available(p));
        let action = roll.update(state, &canvas::Event::Mouse(MouseEvent::ButtonPressed(button)), BOUNDS, Cursor::Available(p)).unwrap();
        let (message, _, status) = action.into_inner();
        (message, status)
    }

    fn note_point(app: &App) -> Point {
        let roll = Roll { app, focused: true };
        let r = roll.note_rect(&notes(app)[0]);
        Point::new(r.x + r.width / 2.0, r.y + r.height / 2.0)
    }

    #[test]
    fn command_drag_on_empty_space_selects_a_box_without_drawing() {
        let app = App::boot().0;
        let mut state = CanvasState::default();
        let (message, status) = press(&app, &mut state, Button::Left, Modifiers::COMMAND, Point::new(200.0, 100.0));
        assert!(message.is_none());
        assert_eq!(status, Status::Captured);
        assert!(matches!(state.drag, Some(Drag::Box { additive: false, .. })));
        let mut state = CanvasState::default();
        press(&app, &mut state, Button::Left, Modifiers::COMMAND | Modifiers::SHIFT, Point::new(200.0, 100.0));
        assert!(matches!(state.drag, Some(Drag::Box { additive: true, .. })));
    }

    #[test]
    fn right_click_on_empty_space_does_nothing() {
        let app = App::boot().0;
        let mut state = CanvasState::default();
        let (message, status) = press(&app, &mut state, Button::Right, Modifiers::empty(), Point::new(200.0, 100.0));
        assert!(message.is_none());
        assert_eq!(status, Status::Captured);
        assert!(state.drag.is_none());
    }

    #[test]
    fn modifiers_pick_how_a_press_on_a_note_selects() {
        let mut app = App::boot().0;
        let _ = app.update(Message::Add { start: 960, key: 72 }.into());
        let _ = app.update(Message::End.into());
        let p = note_point(&app);
        for (modifiers, pick) in [(Modifiers::empty(), Pick::Replace), (Modifiers::COMMAND, Pick::Toggle), (Modifiers::SHIFT, Pick::Duplicate)] {
            let (message, _) = press(&app, &mut CanvasState::default(), Button::Left, modifiers, p);
            assert!(matches!(message, Some(AppMessage::PianoRoll(Message::Begin { index: 0, edge: None, pick: got })) if got == pick), "{modifiers:?}");
        }
        // A double click no longer deletes.
        let mut state = CanvasState::default();
        press(&app, &mut state, Button::Left, Modifiers::empty(), p);
        let (message, _) = press(&app, &mut state, Button::Left, Modifiers::empty(), p);
        assert!(matches!(message, Some(AppMessage::PianoRoll(Message::Begin { .. }))));
    }

    #[test]
    fn note_edges_resize_from_either_end() {
        let mut app = App::boot().0;
        app.piano_roll.length = daw_model::time::TICKS_PER_BEAT as Ticks;
        let _ = app.update(Message::Add { start: 960, key: 72 }.into());
        let _ = app.update(Message::End.into());
        let roll = Roll { app: &app, focused: true };
        let r = roll.note_rect(&notes(&app)[0]);
        let y = r.y + r.height / 2.0;
        assert_eq!(roll.hit(Point::new(r.x + 2.0, y)), Some((0, Some(Edge::Start))));
        assert_eq!(roll.hit(Point::new(r.x + r.width - 2.0, y)), Some((0, Some(Edge::End))));
        assert_eq!(roll.hit(Point::new(r.x + r.width / 2.0, y)), Some((0, None)));
        // Shift on an edge resizes instead of copying.
        let (message, _) = press(&app, &mut CanvasState::default(), Button::Left, Modifiers::SHIFT, Point::new(r.x + 2.0, y));
        assert!(matches!(message, Some(AppMessage::PianoRoll(Message::Begin { edge: Some(Edge::Start), pick: Pick::Replace, .. }))));
    }

    #[test]
    fn drawing_holds_the_previewed_start_and_pitch_and_ignores_click_jitter() {
        let mut app = App::boot().0;
        app.project.grid = daw_model::time::Grid::Division(16);
        let _ = app.update(Message::Length(960).into());
        let roll = Roll { app: &app, focused: true };
        let p = Point::new(KEYS_WIDTH + app.piano_roll.time.x(210.0), 100.0);
        let preview = roll.placement(p, Modifiers::empty());
        let mut state = CanvasState::default();
        let down = press(&app, &mut state, Button::Left, Modifiers::empty(), p).0.unwrap();
        let _ = app.update(down);
        let drag = |app: &App, state: &mut CanvasState, x| {
            let position = Point::new(x, 122.0);
            let event = canvas::Event::Mouse(MouseEvent::CursorMoved { position });
            Roll { app, focused: true }.update(state, &event, BOUNDS, Cursor::Available(position)).unwrap().into_inner().0
        };
        assert!(drag(&app, &mut state, p.x + 1.0).is_none());
        assert_eq!(notes(&app), &[preview]);
        for tick in [480.0, 730.0] {
            let message = drag(&app, &mut state, KEYS_WIDTH + app.piano_roll.time.x(tick)).unwrap();
            let _ = app.update(message);
        }
        let _ = app.update(Message::End.into());
        assert_eq!(notes(&app), &[Note { length: 720, ..preview }]);
        assert_eq!(app.piano_roll.length, 720);
        let _ = app.update(AppMessage::Action(crate::keys::Action::Undo));
        assert!(notes(&app).is_empty());
    }

    #[test]
    fn shift_layers_a_note_instead_of_switching_to_the_ghost() {
        let mut app = App::boot().0;
        let original = app.selected_channel.unwrap();
        let _ = app.update(Message::Add { start: 960, key: 72 }.into());
        let _ = app.update(Message::End.into());
        let p = note_point(&app);
        let _ = app.update(crate::panels::channel_rack::Message::AddSynth.into());
        assert!(app.piano_roll.selected.is_empty());
        let click = |mods| press(&app, &mut CanvasState::default(), Button::Left, mods, p).0;
        assert!(matches!(click(Modifiers::empty()), Some(AppMessage::PianoRoll(Message::Channel(id))) if id == original));
        assert!(matches!(click(Modifiers::SHIFT), Some(AppMessage::PianoRoll(Message::Add { start: 960, key: 72 }))));
    }

    #[test]
    fn alt_places_a_note_off_the_grid() {
        let app = App::boot().0;
        let roll = Roll { app: &app, focused: true };
        // A point between grid lines, so snapping moves it.
        let grid = |t: Ticks| app.project.grid.snap_floor(t, app.project.signature);
        let x = (200..400).map(|x| x as f32).find(|&x| grid(roll.tick_at(x) as Ticks) != roll.tick_at(x) as Ticks).unwrap();
        let raw = roll.tick_at(x) as Ticks;
        let (message, _) = press(&app, &mut CanvasState::default(), Button::Left, Modifiers::ALT, Point::new(x, 100.0));
        assert!(matches!(message, Some(AppMessage::PianoRoll(Message::Add { start, .. })) if start == raw));
        let (message, _) = press(&app, &mut CanvasState::default(), Button::Left, Modifiers::empty(), Point::new(x, 100.0));
        assert!(matches!(message, Some(AppMessage::PianoRoll(Message::Add { start, .. })) if start != raw));
    }

    #[test]
    fn dragging_along_the_keys_reports_each_new_key() {
        let app = App::boot().0;
        let mut state = CanvasState::default();
        let roll = Roll { app: &app, focused: true };
        let y = |key: i32| roll.key_y(key) + 2.0;
        let (message, _) = press(&app, &mut state, Button::Left, Modifiers::empty(), Point::new(10.0, y(60)));
        assert!(matches!(message, Some(AppMessage::PianoRoll(Message::Keys { from: 60, key: 60, begin: true, .. }))));
        let moved = |state: &mut CanvasState, key: i32| {
            let p = Point::new(10.0, y(key));
            roll.update(state, &canvas::Event::Mouse(MouseEvent::CursorMoved { position: p }), BOUNDS, Cursor::Available(p)).unwrap().into_inner().0
        };
        assert!(matches!(moved(&mut state, 58), Some(AppMessage::PianoRoll(Message::Keys { from: 60, key: 58, begin: false, .. }))));
        assert!(moved(&mut state, 58).is_none(), "the same key plays once");
        let p = Point::new(10.0, y(58));
        let released = roll.update(&mut state, &canvas::Event::Mouse(MouseEvent::ButtonReleased(Button::Left)), BOUNDS, Cursor::Available(p));
        assert!(matches!(released.unwrap().into_inner().0, Some(AppMessage::PianoRoll(Message::KeysReleased))));
    }
}
