//! The arrangement canvas: drawing tracks and clips, and turning mouse
//! input into playlist messages.

use daw_engine::input::Take;
use daw_engine::song::PlayMode;
use daw_model::tempo::TempoMap;
use daw_model::time::Ticks;
use daw_model::{Clip, ClipId, ClipSource, Source};
use crate::input::Modifiers;
use crate::ui::canvas::{self, Frame, mouse, Path, Stroke};
use crate::input::{Point, Rectangle, Size};
use rune::Color;

use super::{Edge, Message, State, loop_tick, source_name};
use crate::panels::timeline::Pick;
use crate::app::{App, Message as AppMessage};
use crate::menu;
use crate::panels::timeline::{self, Clicks, RULER_HEIGHT, Wheel};
use crate::processing::PEAK_FRAMES;
use crate::theme;

pub const HEADER_WIDTH: f32 = 84.0;
const EDGE: f32 = 5.0;
/// Left part of a track header that toggles mute.
const MUTE_WIDTH: f32 = 16.0;
/// Height of the bottom part of the ruler that moves and resizes the loop.
const LOOP_STRIP: f32 = 9.0;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::canvas::{Program, Status};

    #[test]
    fn right_click_on_a_clip_opens_its_menu_without_removing_it() {
        let mut app = App::boot().0;
        let id = app.project.add_clip(0, 0, ClipSource::Pattern(app.selected_pattern));
        let arrangement = Arrangement { tempo: app.project.tempo_map(), app: &app };
        let event = canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right));
        let cursor = mouse::Cursor::Available(Point::new(HEADER_WIDTH + 20.0, RULER_HEIGHT + 10.0));
        let action = arrangement.update(&mut CanvasState::default(), &event, Rectangle::with_size(Size::new(800.0, 500.0)), cursor).unwrap();
        let (message, _, status) = action.into_inner();
        assert!(matches!(message, Some(AppMessage::Menu(menu::Message::Open(menu::Item::Clip(clicked)))) if clicked == id));
        assert_eq!(status, Status::Captured);
        assert_eq!(app.project.playlist.clips.len(), 1);
    }

    const BOUNDS: Rectangle = Rectangle { x: 0.0, y: 0.0, width: 800.0, height: 500.0 };

    /// Send `event` at `p` with `modifiers`; returns the published message.
    fn send(app: &App, state: &mut CanvasState, modifiers: Modifiers, event: mouse::Event, p: Point) -> Option<AppMessage> {
        let arrangement = Arrangement { tempo: app.project.tempo_map(), app };
        let cursor = mouse::Cursor::Available(p);
        let _ = arrangement.update(state, &canvas::Event::Keyboard(crate::input::Event::ModifiersChanged(modifiers)), BOUNDS, cursor);
        arrangement.update(state, &canvas::Event::Mouse(event), BOUNDS, cursor).and_then(|a| a.into_inner().0)
    }

    #[test]
    fn track_drag_respects_scroll_and_zoom_and_commits_only_on_drop() {
        let mut app = App::boot().0;
        app.playlist.top_track = 2;
        app.playlist.track_height = 48.0;
        let mut state = CanvasState::default();
        let mut event = |event, p| send(&app, &mut state, Modifiers::empty(), event, p);
        let press = mouse::Event::ButtonPressed(mouse::Button::Left);
        let release = mouse::Event::ButtonReleased(mouse::Button::Left);
        let start = Point::new(40.0, RULER_HEIGHT + 70.0);
        let end = Point::new(HEADER_WIDTH + 20.0, start.y + 96.0);
        assert!(matches!(event(press, start), Some(AppMessage::Playlist(Message::SelectTrack(3)))));
        assert!(event(mouse::Event::CursorMoved { position: end }, end).is_none());
        assert!(matches!(event(release, end), Some(AppMessage::Playlist(Message::MoveTrack { from: 3, to: 5 }))));
        // A click still selects. The mute dot and context menu never start a drag.
        event(press, start);
        assert!(event(release, start).is_none());
        assert!(matches!(event(press, Point::new(12.0, start.y)), Some(AppMessage::Playlist(Message::Mute(3)))));
        assert!(event(release, end).is_none());
        let menu = event(mouse::Event::ButtonPressed(mouse::Button::Right), start);
        assert!(matches!(menu, Some(AppMessage::Menu(menu::Message::Open(menu::Item::Track(3))))));
        assert!(event(release, end).is_none());
    }

    #[test]
    fn slight_motion_after_placing_a_clip_does_not_advance_a_grid_step() {
        let mut app = App::boot().0;
        app.project.grid = daw_model::time::Grid::Division(16);
        let mut state = CanvasState::default();
        let p = Point::new(HEADER_WIDTH + app.playlist.time.x(210.0), RULER_HEIGHT + 10.0);
        let down = send(&app, &mut state, Modifiers::empty(), mouse::Event::ButtonPressed(mouse::Button::Left), p);
        let _ = app.update(down.unwrap());
        let position = Point::new(p.x + 0.5, p.y);
        let motion = send(&app, &mut state, Modifiers::empty(), mouse::Event::CursorMoved { position }, position);
        let _ = app.update(motion.unwrap());
        let _ = app.update(Message::End.into());
        assert_eq!(app.project.playlist.clips[0].start, 0);
    }

    #[test]
    fn ruler_click_seeks_drag_loops_and_right_click_clears() {
        let mut app = App::boot().0;
        let (left, right) = (Point::new(HEADER_WIDTH + 40.0, 10.0), Point::new(HEADER_WIDTH + 200.0, 10.0));
        let mut state = CanvasState::default();
        send(&app, &mut state, Modifiers::empty(), mouse::Event::ButtonPressed(mouse::Button::Left), left);
        let released = send(&app, &mut state, Modifiers::empty(), mouse::Event::ButtonReleased(mouse::Button::Left), left);
        assert!(matches!(released, Some(AppMessage::Playlist(Message::Seek(_)))));

        let mut state = CanvasState::default();
        send(&app, &mut state, Modifiers::empty(), mouse::Event::ButtonPressed(mouse::Button::Left), left);
        send(&app, &mut state, Modifiers::empty(), mouse::Event::CursorMoved { position: right }, right);
        let released = send(&app, &mut state, Modifiers::empty(), mouse::Event::ButtonReleased(mouse::Button::Left), right);
        let Some(AppMessage::Playlist(message @ Message::Loop(Some(_)))) = released else { panic!("a drag sets the loop: {released:?}") };
        let _ = app.update(message.into());
        assert!(app.project.playlist.loop_range.is_some());

        let clicked = send(&app, &mut CanvasState::default(), Modifiers::empty(), mouse::Event::ButtonPressed(mouse::Button::Right), left);
        assert!(matches!(clicked, Some(AppMessage::Playlist(Message::Loop(None)))));
        app.project.playlist.loop_range = None;
        let clicked = send(&app, &mut CanvasState::default(), Modifiers::empty(), mouse::Event::ButtonPressed(mouse::Button::Right), left);
        assert!(clicked.is_none(), "no loop to clear, so no undo step");
    }

    #[test]
    fn command_drag_selects_and_shift_drag_copies() {
        let mut app = App::boot().0;
        app.project.add_clip(0, 0, ClipSource::Pattern(app.selected_pattern));
        let empty = Point::new(HEADER_WIDTH + 400.0, RULER_HEIGHT + 100.0);
        let mut state = CanvasState::default();
        let message = send(&app, &mut state, Modifiers::COMMAND, mouse::Event::ButtonPressed(mouse::Button::Left), empty);
        assert!(message.is_none());
        assert!(matches!(state.drag, Some(Drag::Box { additive: false, .. })));
        let clip = Point::new(HEADER_WIDTH + 20.0, RULER_HEIGHT + 10.0);
        let message = send(&app, &mut CanvasState::default(), Modifiers::SHIFT, mouse::Event::ButtonPressed(mouse::Button::Left), clip);
        assert!(matches!(message, Some(AppMessage::Playlist(Message::Begin { edge: None, pick: Pick::Duplicate, .. }))));
        let message = send(&app, &mut CanvasState::default(), Modifiers::empty(), mouse::Event::ButtonPressed(mouse::Button::Right), empty);
        assert!(message.is_none(), "right-click on empty space does nothing");
    }
}

pub(super) struct Arrangement<'a> {
    pub(super) app: &'a App,
    pub(super) tempo: TempoMap,
}

#[derive(Debug, Clone, Copy)]
enum Drag {
    Track { from: usize, start_y: f32 },
    /// Muting or unmuting the tracks whose dots the pointer passes.
    Mute { mute: bool },
    Clips { tick: f64, track: i32 },
    /// From a tick and a row, so the corner stays put while the view scrolls.
    Box { from: (f64, f32), to: Point, additive: bool },
    /// An end of the loop, while the other one at `fixed` stays.
    LoopEdge { fixed: f64, from: f64, to: f64 },
    /// The whole loop.
    LoopMove { from: f64, to: f64 },
    /// A press in the ruler: a click seeks to `from` on release, and a drag
    /// sets the loop from `from` to `to`.
    Ruler { from: f64, to: f64 },
}

#[derive(Debug, Default)]
pub struct CanvasState {
    drag: Option<Drag>,
    modifiers: Modifiers,
    clicks: Clicks,
}

impl Arrangement<'_> {
    fn state(&self) -> &State {
        &self.app.playlist
    }

    fn track_at(&self, y: f32) -> i32 {
        self.state().top_track as i32 + ((y - RULER_HEIGHT) / self.state().track_height).floor() as i32
    }

    fn track_y(&self, track: usize) -> f32 {
        self.row_y(track as f32)
    }

    /// A height as tracks from the top of the song, and back.
    fn row_at(&self, y: f32) -> f32 {
        self.state().top_track as f32 + (y - RULER_HEIGHT) / self.state().track_height
    }

    fn row_y(&self, row: f32) -> f32 {
        RULER_HEIGHT + (row - self.state().top_track as f32) * self.state().track_height
    }

    /// Where a file dropped at `p` starts, and its track.
    pub(super) fn drop_at(&self, p: Point, modifiers: Modifiers) -> (Ticks, usize) {
        (self.placement(self.tick_at(p.x.max(HEADER_WIDTH)), modifiers), self.track_at(p.y).max(0) as usize)
    }

    /// The part of the loop under a point in the ruler: an end, or its strip.
    fn loop_at(&self, p: Point) -> Option<Option<Edge>> {
        let (a, b) = self.app.project.playlist.loop_range?;
        let x = |tick: Ticks| HEADER_WIDTH + self.state().time.x(tick as f64);
        if p.x < HEADER_WIDTH || !(RULER_HEIGHT - LOOP_STRIP..RULER_HEIGHT).contains(&p.y) { return None; }
        if (p.x - x(b)).abs() <= EDGE { return Some(Some(Edge::End)); }
        if (p.x - x(a)).abs() <= EDGE { return Some(Some(Edge::Start)); }
        (x(a)..x(b)).contains(&p.x).then_some(None)
    }

    /// The loop as the drag in progress leaves it.
    fn dragged_loop(&self, drag: Option<Drag>) -> Option<(f64, f64)> {
        match drag? {
            Drag::Ruler { from, to } if self.is_loop(from, to) => Some((from.min(to), from.max(to))),
            Drag::LoopEdge { fixed, from, to } if self.is_loop(from, to) && self.is_loop(fixed, to) => Some((fixed.min(to), fixed.max(to))),
            Drag::LoopMove { from, to } if self.is_loop(from, to) => {
                let (a, b) = self.app.project.playlist.loop_range?;
                let project = &self.app.project;
                let by = timeline::snap_delta(to - from, project.grid, project.signature, false).max(-(a as i64)) as f64;
                Some((a as f64 + by, b as f64 + by))
            }
            _ => None,
        }
    }

    /// A drop on a row takes its position. Use the same target for the
    /// insertion line and release, including after vertical scrolling.
    fn track_drop(&self, from: usize, start_y: f32, bounds: Rectangle, cursor: mouse::Cursor) -> Option<usize> {
        let y = cursor.position_from(bounds.position())?.y;
        if (y - start_y).abs() < 4.0 { return None; }
        let last = self.app.project.playlist.tracks.len().checked_sub(1)?;
        let y = y.min(bounds.height - 1.0).max(RULER_HEIGHT);
        let to = (self.track_at(y) as usize).min(last);
        (from != to).then_some(to)
    }

    fn tick_at(&self, x: f32) -> f64 {
        self.state().time.tick(x - HEADER_WIDTH)
    }

    /// Whether a ruler drag from `from` to `to` went far enough to set a loop.
    fn is_loop(&self, from: f64, to: f64) -> bool {
        let view = self.state().time;
        (view.x(to) - view.x(from)).abs() >= 3.0
    }

    fn marker_tick(&self, tick: f64) -> Ticks {
        timeline::marker_tick(tick, self.app.project.grid, self.app.project.signature)
    }

    fn placement(&self, tick: f64, modifiers: Modifiers) -> Ticks {
        let project = &self.app.project;
        timeline::placement_tick(tick, project.grid, project.signature, modifiers)
    }

    fn draw_placement(&self, frame: &mut Frame, p: Point) {
        let app = self.app;
        if p.x < HEADER_WIDTH || p.y < RULER_HEIGHT || timeline::box_select(app.ui.modifiers) || self.hit(p).is_some() {
            return;
        }
        let source = super::brush(app);
        let start = self.placement(self.tick_at(p.x), app.ui.modifiers);
        let length = match source {
            ClipSource::Pattern(id) => app.project.pattern(id).map(|p| p.length),
            ClipSource::Automation(id) => app.project.automation_clip(id).map(|a| a.length),
            // Never open a file on mouse movement. Wait for the waveform cache.
            ClipSource::Audio(id) => app.project.channel(id).and_then(|channel| {
                let Source::Audio { path } = &channel.source else { return None };
                let (sample, _) = app.session.waveform(path)?;
                let seconds = sample.left.len() as f64 / sample.sample_rate;
                Some(super::audio_ticks(&self.tempo, start as f64, seconds))
            }),
        };
        let Some(length) = length else { return };
        let view = self.state().time;
        let x = HEADER_WIDTH + view.x(start as f64);
        let y = self.track_y(self.track_at(p.y) as usize) + 2.0;
        let width = (view.x((start + length) as f64) - view.x(start as f64) - 1.0).max(2.0);
        let height = self.state().track_height - 4.0;
        let tint = app.project.clip_color(source).map(theme::rgb).unwrap_or(theme::TEXT_DIM);
        timeline::preview(frame, Point::new(x, y), Size::new(width, height), tint);
        let left = x.max(HEADER_WIDTH) + 4.0;
        let name = timeline::fit(&format!("+ {}", source_name(app, source)), x + width - left - 2.0);
        timeline::label(frame, name, Point::new(left, y + (height - theme::SMALL) / 2.0 - 1.0), theme::TEXT);
    }

    fn clip_rect(&self, clip: &Clip) -> Rectangle {
        let view = self.state().time;
        let x = HEADER_WIDTH + view.x(clip.start as f64);
        let width = (view.x(clip.end() as f64) - view.x(clip.start as f64)).max(3.0);
        Rectangle { x, y: self.track_y(clip.track), width, height: self.state().track_height }
    }

    /// The clip under `p`, and the edge when `p` is on one.
    fn hit(&self, p: Point) -> Option<(ClipId, Option<Edge>)> {
        self.app.project.playlist.clips.iter().rev().find_map(|c| {
            let r = self.clip_rect(c);
            let edge = match p.x {
                _ if r.width <= EDGE * 3.0 => None,
                x if x > r.x + r.width - EDGE => Some(Edge::End),
                x if x < r.x + EDGE => Some(Edge::Start),
                _ => None,
            };
            r.contains(p).then_some((c.id, edge))
        })
    }

    fn draw_clip(&self, frame: &mut Frame, clip: &Clip, selected: bool) {
        let app = self.app;
        let r = self.clip_rect(clip);
        let tint = app.project.clip_color(clip.source).map(theme::rgb);
        // Clips on a muted track look muted too.
        let muted = clip.muted || app.project.playlist.tracks.get(clip.track).is_some_and(|t| t.mute);
        // A body tinted with the clip's color, a stronger band behind the name,
        // and an accent ring while selected.
        let base = tint.unwrap_or(theme::TEXT_FAINT);
        let (background, band, content, text) = if muted {
            (theme::mix(theme::BG, base, 0.08), theme::mix(theme::BG, base, 0.16), theme::FILL_DIM, theme::TEXT_FAINT)
        } else {
            (theme::mix(theme::SURFACE, base, 0.22), theme::mix(theme::SURFACE, base, 0.42), theme::mix(base, theme::TEXT, 0.25), theme::TEXT)
        };
        let body = Rectangle { x: r.x, y: r.y + 1.0, width: r.width - 1.0, height: r.height - 2.0 };
        let radius = 4.0;
        if selected {
            frame.round_rectangle(body.position(), body.size(), radius, theme::ACCENT);
            let inset = Rectangle { x: body.x + 1.5, y: body.y + 1.5, width: body.width - 3.0, height: body.height - 3.0 };
            frame.round_rectangle(inset.position(), inset.size(), radius - 1.0, background);
        } else {
            frame.round_rectangle(body.position(), body.size(), radius, background);
        }
        let band_height = 14.0f32.min(body.height);
        frame.round_rectangle(Point::new(body.x + if selected { 1.5 } else { 0.0 }, body.y + if selected { 1.5 } else { 0.0 }),
            Size::new(body.width - if selected { 3.0 } else { 0.0 }, band_height - if selected { 1.5 } else { 0.0 }), radius - 1.0, band);
        let plain = muted;
        let inner = Rectangle { y: body.y + 13.0, height: (body.height - 15.0).max(1.0), ..body };
        let view = self.state().time;
        match clip.source {
            ClipSource::Pattern(id) => {
                let Some(pattern) = app.project.pattern(id) else { return };
                let keys: Vec<u8> = pattern.lanes.iter().flat_map(|l| l.notes.iter().map(|n| n.key)).collect();
                let (low, high) = (keys.iter().min().copied().unwrap_or(60), keys.iter().max().copied().unwrap_or(60));
                let span = f32::from(high - low + 1);
                let length = pattern.length.max(1);
                for lane in &pattern.lanes {
                    // Several channels: each lane's notes in its channel color.
                    let content = if plain || tint.is_some() { content } else { theme::rgb(app.project.channel_color(lane.channel)) };
                    for note in &lane.notes {
                        // Repeat the pattern across the clip.
                        let mut repeat = 0;
                        loop {
                            let start = clip.start as i64 + (repeat * length + note.start) as i64 - clip.offset as i64;
                            if start >= clip.end() as i64 {
                                break;
                            }
                            repeat += 1;
                            if start < clip.start as i64 {
                                continue;
                            }
                            let x = HEADER_WIDTH + view.x(start as f64);
                            let end = (start + note.length as i64).min(clip.end() as i64);
                            let width = (HEADER_WIDTH + view.x(end as f64) - x).max(1.0);
                            let y = inner.y + inner.height * (1.0 - (f32::from(note.key - low) + 1.0) / span);
                            let height = (inner.height / span).clamp(1.0, 3.0);
                            frame.fill_rectangle(Point::new(x, y), Size::new(width, height), content);
                        }
                    }
                }
            }
            ClipSource::Automation(id) => {
                let Some(automation) = app.project.automation_clip(id) else { return };
                let length = automation.length.max(1) as f64;
                let right = inner.x + inner.width;
                let path = Path::new(|b| {
                    let mut x = inner.x;
                    let mut first = true;
                    loop {
                        let x_end = x.min(right);
                        // Clamp so rounding at the clip edges cannot land a
                        // sample outside the clip and wrap it to the other end.
                        let within = (view.tick(x_end - HEADER_WIDTH) - clip.start as f64).clamp(0.0, clip.length as f64);
                        let tick = loop_tick(within + clip.offset as f64, length);
                        let value = automation.envelope.value_at(tick).unwrap_or(0.5);
                        let point = Point::new(x_end, inner.y + inner.height * (1.0 - value));
                        if first {
                            b.move_to(point);
                            first = false;
                        } else {
                            b.line_to(point);
                        }
                        if x >= right {
                            break;
                        }
                        x += 2.0;
                    }
                });
                frame.stroke(&path, Stroke::default().with_color(content).with_width(1.0));
            }
            ClipSource::Audio(channel) => {
                let Some(Source::Audio { path }) = app.project.channel(channel).map(|c| &c.source) else { return };
                let prepared = app.project.playlist.clips.iter().find(|c| c.id == clip.id).map_or(clip.audio, |c| c.audio);
                let Some((sample, peaks)) = app.session.waveform(&daw_engine::audio::cache_key(path, prepared)) else { return };
                let ratio = clip.audio.stretch / prepared.stretch;
                let file_start = clip.start as f64 - clip.offset as f64;
                let frame_at = |x: f32| self.tempo.seconds_between(file_start, view.tick(x - HEADER_WIDTH)) * sample.sample_rate / ratio;
                let level = |from: usize, to: usize| {
                    let peaks = peaks.get(from / PEAK_FRAMES..(to - 1) / PEAK_FRAMES + 1).unwrap_or_default();
                    peaks.iter().fold(0.0f32, |m, &p| m.max(p))
                };
                draw_waveform(frame, inner, sample.left.len(), frame_at, level, content);
            }
        }
        let name = source_name(app, clip.source);
        let name = if clip.muted { format!("{name} (muted)") } else { name };
        let visible_x = body.x.max(HEADER_WIDTH);
        let name = timeline::fit(&name, body.x + body.width - visible_x - 4.0);
        timeline::label(frame, name, Point::new(visible_x + 4.0, body.y), text);
    }
}

impl Arrangement<'_> {
    /// The take being recorded, on the track it will land on.
    fn draw_take(&self, frame: &mut Frame, take: &Take) {
        let app = self.app;
        let channels = usize::from(take.channels.max(1));
        let frames = take.samples.len() / channels;
        let rate = f64::from(take.sample_rate);
        let start = take.start;
        let end = start + self.tempo.ticks_spanned(start, frames as f64 / rate);
        if end <= start {
            return;
        }
        let clips = &app.project.playlist.clips;
        let busy = |track: usize| clips.iter().any(|c| c.track == track && (c.start as f64) < end && (c.end() as f64) > start);
        let track = (0..app.project.playlist.tracks.len()).find(|&t| !busy(t)).unwrap_or(app.project.playlist.tracks.len());
        let view = self.state().time;
        let x = HEADER_WIDTH + view.x(start);
        let body = Rectangle {
            x,
            y: self.track_y(track) + 1.0,
            width: (HEADER_WIDTH + view.x(end) - x).max(1.0),
            height: self.state().track_height - 2.0,
        };
        frame.fill_rectangle(body.position(), body.size(), theme::CONTROL_HOVER);
        let inner = Rectangle { y: body.y + 13.0, height: (body.height - 15.0).max(1.0), ..body };
        let frame_at = |x: f32| self.tempo.seconds_between(start, view.tick(x - HEADER_WIDTH)) * rate;
        // Look at a bounded number of frames per column: the take has no
        // peak summary yet and grows every tick.
        let level = |from: usize, to: usize| {
            let stride = ((to - from) / 64).max(1);
            let samples = take.samples[from * channels..to * channels].chunks(channels).step_by(stride);
            samples.flatten().fold(0.0f32, |m, s| m.max(s.abs()))
        };
        draw_waveform(frame, inner, frames, frame_at, level, theme::FILL);
        let visible_x = body.x.max(HEADER_WIDTH);
        let name = timeline::fit("recording", body.x + body.width - visible_x - 4.0);
        timeline::label(frame, name, Point::new(visible_x + 3.0, body.y), theme::TEXT);
    }
}

/// Draw a waveform across `area`, two pixels per column. `frame_at` maps a
/// canvas x to a frame of the file, which has `frames` frames, and `level`
/// gives the peak of frames `from..to`, where `from < to`.
fn draw_waveform(
    frame: &mut Frame,
    area: Rectangle,
    frames: usize,
    frame_at: impl Fn(f32) -> f64,
    level: impl Fn(usize, usize) -> f32,
    color: Color,
) {
    const COLUMN: f32 = 2.0;
    let middle = area.y + area.height / 2.0;
    let mut x = area.x.max(HEADER_WIDTH);
    while x < area.x + area.width {
        let from = frame_at(x).max(0.0) as usize;
        let to = (frame_at(x + COLUMN).max(0.0) as usize).max(from + 1).min(frames);
        if from < to {
            let half = (level(from, to).min(1.0) * area.height / 2.0).max(0.5);
            frame.fill_rectangle(Point::new(x, middle - half), Size::new(COLUMN - 0.5, half * 2.0), color);
        }
        x += COLUMN;
    }
}

impl canvas::Program for Arrangement<'_> {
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
                let tick = self.tick_at(p.x);
                if p.y < RULER_HEIGHT {
                    if p.x < HEADER_WIDTH {
                        return None;
                    }
                    return match button {
                        Button::Left => {
                            let range = self.app.project.playlist.loop_range.map(|(a, b)| (a as f64, b as f64));
                            state.drag = Some(match (self.loop_at(p), range) {
                                (Some(Some(Edge::Start)), Some((_, b))) => Drag::LoopEdge { fixed: b, from: tick, to: tick },
                                (Some(Some(Edge::End)), Some((a, _))) => Drag::LoopEdge { fixed: a, from: tick, to: tick },
                                (Some(None), _) => Drag::LoopMove { from: tick, to: tick },
                                _ => Drag::Ruler { from: tick, to: tick },
                            });
                            Some(canvas::Action::request_redraw().and_capture())
                        }
                        Button::Right if self.app.project.playlist.loop_range.is_some() => publish(Message::Loop(None)),
                        Button::Right => Some(canvas::Action::capture()),
                    };
                }
                let track = self.track_at(p.y).max(0);
                if p.x < HEADER_WIDTH {
                    let track = track as usize;
                    if track >= self.app.project.playlist.tracks.len() {
                        return None;
                    }
                    if *button == Button::Right {
                        let open = AppMessage::from(menu::Message::Open(menu::Item::Track(track)));
                        return Some(canvas::Action::publish(open).and_capture());
                    }
                    if *button != Button::Left { return None; }
                    if p.x < MUTE_WIDTH {
                        state.drag = Some(Drag::Mute { mute: !self.app.project.playlist.tracks[track].mute });
                        return publish(Message::Mute(track));
                    }
                    if state.clicks.press(p) {
                        return Some(canvas::Action::publish(menu::Message::OpenRename(menu::Item::Track(track))).and_capture());
                    }
                    state.drag = Some(Drag::Track { from: track, start_y: p.y });
                    return publish(Message::SelectTrack(track));
                }
                let double = state.clicks.press(p);
                let modifiers = state.modifiers;
                match (button, self.hit(p)) {
                    (Button::Left, Some((id, _))) if modifiers.alt() => publish(Message::Split(id, tick)),
                    (Button::Left, Some((id, _))) if double => publish(Message::Open(id)),
                    (Button::Left, Some((id, edge))) => {
                        state.drag = Some(Drag::Clips { tick, track });
                        publish(Message::Begin { id, edge, pick: Pick::from_modifiers(modifiers, edge.is_some()) })
                    }
                    (Button::Left, None) if timeline::box_select(modifiers) => {
                        state.drag = Some(Drag::Box { from: (tick, self.row_at(p.y)), to: p, additive: modifiers.shift() });
                        Some(canvas::Action::request_redraw().and_capture())
                    }
                    (Button::Left, None) => {
                        let start = self.placement(tick, modifiers);
                        // Drag relative to the actual press, not the snapped left edge.
                        state.drag = Some(Drag::Clips { tick, track });
                        publish(Message::Add { start, track: track as usize })
                    }
                    (Button::Right, Some((id, _))) => {
                        let open = menu::Message::Open(menu::Item::Clip(id));
                        Some(canvas::Action::publish(open).and_capture())
                    }
                    (Button::Right, None) => Some(canvas::Action::capture()),
                }
            }
            canvas::Event::Mouse(MouseEvent::CursorMoved { .. }) => {
                let p = cursor.position_from(bounds.position())?;
                let tick = self.tick_at(p.x);
                match state.drag.as_mut()? {
                    Drag::Track { .. } => Some(canvas::Action::request_redraw()),
                    Drag::Mute { mute } => {
                        let track = usize::try_from(self.track_at(p.y)).ok()?;
                        self.app.project.playlist.tracks.get(track).filter(|t| t.mute != *mute)?;
                        publish(Message::Mute(track))
                    }
                    Drag::Clips { tick: origin, track } => publish(Message::Drag {
                        ticks: tick - *origin,
                        tracks: self.track_at(p.y) - *track,
                        bypass: timeline::snap_bypass(state.modifiers),
                    }),
                    Drag::Box { to, .. } => {
                        *to = p;
                        Some(canvas::Action::request_redraw())
                    }
                    Drag::Ruler { to, .. } | Drag::LoopEdge { to, .. } | Drag::LoopMove { to, .. } => {
                        *to = tick;
                        Some(canvas::Action::request_redraw())
                    }
                }
            }
            canvas::Event::Mouse(MouseEvent::ButtonReleased(_)) => match state.drag.take()? {
                Drag::Track { from, start_y } => {
                    let to = self.track_drop(from, start_y, bounds, cursor)?;
                    state.clicks = Clicks::default();
                    publish(Message::MoveTrack { from, to })
                }
                Drag::Mute { .. } => Some(canvas::Action::capture()),
                Drag::Clips { .. } => publish(Message::End),
                Drag::Box { from, to, additive } => publish(Message::BoxSelect {
                    from: (from.0, from.1.max(0.0) as usize),
                    to: (self.tick_at(to.x), self.track_at(to.y).max(0) as usize),
                    additive,
                }),
                drag @ (Drag::Ruler { from, to } | Drag::LoopEdge { from, to, .. } | Drag::LoopMove { from, to }) => {
                    match self.dragged_loop(Some(drag)) {
                        Some(range) => publish(Message::Loop(Some(range))),
                        // A click seeks, on the loop's strip too.
                        None if !self.is_loop(from, to) => publish(Message::Seek(from)),
                        None => Some(canvas::Action::request_redraw()),
                    }
                }
            },
            canvas::Event::Mouse(MouseEvent::Cancelled) => match state.drag.take()? {
                Drag::Clips { .. } => publish(Message::Cancel),
                Drag::Mute { .. } => Some(canvas::Action::publish(AppMessage::CancelEdit)),
                _ => Some(canvas::Action::request_redraw()),
            },
            canvas::Event::Mouse(MouseEvent::WheelScrolled { delta }) => {
                let p = cursor.position_in(bounds)?;
                match Wheel::from_event(self.state().time, *delta, state.modifiers, p.x - HEADER_WIDTH) {
                    Wheel::Time(view) => publish(Message::View(view)),
                    Wheel::Vertical(steps) => publish(Message::ScrollTracks(-steps.round() as i32)),
                    Wheel::Height(steps) => publish(Message::ZoomTracks { steps, y: p.y }),
                    Wheel::Alternate(_) => None,
                }
            }
            _ => None,
        }
    }

    fn draw(&self, state: &CanvasState, frame: &mut Frame, bounds: Rectangle, cursor: mouse::Cursor) {
        let app = self.app;
        let playlist = self.state();
        let size = bounds.size();
        let area = Size::new(size.width - HEADER_WIDTH, size.height - RULER_HEIGHT);
        let th = playlist.track_height;

        timeline::draw_grid(frame, playlist.time, HEADER_WIDTH, RULER_HEIGHT, area, app.project.signature, app.project.grid);
        let last_track = self.track_at(size.height).max(0) as usize;
        for track in playlist.top_track..=last_track {
            let y = self.track_y(track) + th - 1.0;
            frame.fill_rectangle(Point::new(HEADER_WIDTH, y), Size::new(area.width, 1.0), theme::GRID);
        }

        // A copying drag leaves the originals in place and draws the copies
        // over them; other drags draw the clips where they would land.
        let copying = playlist.duplicating && !playlist.drag_preview.is_empty();
        let visible = |clip: &Clip| clip.track >= playlist.top_track && clip.track <= last_track;
        for clip in &app.project.playlist.clips {
            let clip = if copying { clip } else { playlist.drag_preview.iter().find(|c| c.id == clip.id).unwrap_or(clip) };
            if !visible(clip) { continue; }
            let selected = !copying && playlist.selected.contains(&clip.id);
            self.draw_clip(frame, clip, selected);
        }
        if copying {
            for clip in playlist.drag_preview.iter().filter(|c| visible(c)) {
                self.draw_clip(frame, clip, true);
            }
        }
        if let Some(take) = app.session.current_take() {
            self.draw_take(frame, take);
        }

        if let Some(("playlist", p)) = app.ui.drop {
            let (start, track) = self.drop_at(p, app.ui.modifiers);
            let at = Point::new(HEADER_WIDTH + playlist.time.x(start as f64), self.track_y(track) + 1.0);
            timeline::preview(frame, at, Size::new((size.width - at.x).clamp(2.0, 120.0), th - 2.0), theme::ACCENT);
            frame.fill_rectangle(at, Size::new(2.0, th - 2.0), theme::ACCENT);
        } else if state.drag.is_none() && let Some(p) = cursor.position_in(bounds) {
            self.draw_placement(frame, p);
        }

        if let Some(Drag::Box { from, to, .. }) = state.drag {
            timeline::draw_box(frame, Point::new(HEADER_WIDTH + playlist.time.x(from.0), self.row_y(from.1)), to);
        }

        // Track headers.
        frame.fill_rectangle(Point::new(0.0, RULER_HEIGHT), Size::new(HEADER_WIDTH, area.height), theme::HEADER);
        for track in playlist.top_track..=last_track {
            let Some(info) = app.project.playlist.tracks.get(track) else { break };
            let y = self.track_y(track);
            if playlist.selected_track == Some(track) {
                frame.fill_rectangle(Point::new(0.0, y), Size::new(HEADER_WIDTH, th - 1.0), theme::RAISED);
                frame.fill_rectangle(Point::new(0.0, y), Size::new(2.0, th - 1.0), theme::ACCENT);
            }
            frame.fill_rectangle(Point::new(0.0, y + th - 1.0), Size::new(HEADER_WIDTH, 1.0), theme::LINE);
            let color = if info.mute { theme::TEXT_FAINT } else { theme::TEXT };
            timeline::label(frame, timeline::fit(&crate::panels::sentence(&info.name), HEADER_WIDTH - MUTE_WIDTH - 10.0), Point::new(MUTE_WIDTH + 8.0, y + th / 2.0 - 7.0), color);
            // Mute toggle: a dot, hollow while the track plays, lit while muted.
            let center = Point::new(4.0 + MUTE_WIDTH / 2.0, y + th / 2.0);
            if info.mute {
                frame.fill(&Path::circle(center, 4.5), theme::ACCENT);
            } else {
                frame.stroke(&Path::circle(center, 4.0), Stroke::default().with_color(theme::TEXT_FAINT).with_width(1.0));
            }
        }

        if let Some(Drag::Track { from, start_y }) = state.drag
            && let Some(to) = self.track_drop(from, start_y, bounds, cursor)
        {
            frame.fill_rectangle(Point::new(0.0, self.track_y(from)), Size::new(size.width, th), theme::ACCENT_SOFT);
            // Moving down inserts below the target; moving up inserts above it.
            let edge = self.track_y(if to > from { to + 1 } else { to });
            let y = (edge - 1.0).min(size.height - 2.0).max(RULER_HEIGHT);
            frame.fill_rectangle(Point::new(0.0, y), Size::new(size.width, 2.0), theme::ACCENT);
        }

        timeline::draw_ruler(frame, playlist.time, HEADER_WIDTH, area.width, app.project.signature);
        let loop_range = self.dragged_loop(state.drag)
            .or(app.project.playlist.loop_range.map(|(a, b)| (a as f64, b as f64)));
        if let Some((a, b)) = loop_range {
            let x0 = HEADER_WIDTH + playlist.time.x(a).max(0.0);
            let x1 = HEADER_WIDTH + playlist.time.x(b);
            if x1 > x0 {
                // Lit while the pointer is on the strip that moves it.
                let lit = matches!(state.drag, Some(Drag::LoopEdge { .. } | Drag::LoopMove { .. }))
                    || state.drag.is_none() && cursor.position_in(bounds).is_some_and(|p| self.loop_at(p).is_some());
                frame.fill_rectangle(Point::new(x0, 0.0), Size::new(x1 - x0, RULER_HEIGHT - 1.0), theme::BRIGHT.alpha(0.07));
                frame.fill_rectangle(Point::new(x0, RULER_HEIGHT - 5.0), Size::new(x1 - x0, 5.0), if lit { theme::TEXT_DIM } else { theme::FILL });
                for x in [x0, x1 - 2.0] {
                    frame.fill_rectangle(Point::new(x, RULER_HEIGHT - LOOP_STRIP), Size::new(2.0, LOOP_STRIP), theme::TEXT_DIM);
                }
            }
        }
        frame.fill_rectangle(Point::ORIGIN, Size::new(HEADER_WIDTH, RULER_HEIGHT), theme::HEADER);
        // While dragging in the ruler, the marker follows the pointer.
        let seeking = match state.drag {
            Some(Drag::Ruler { from, to } | Drag::LoopEdge { from, to, .. } | Drag::LoopMove { from, to }) if !self.is_loop(from, to) => Some(self.marker_tick(from) as f64),
            _ => None,
        };
        if let Some(tick) = seeking {
            timeline::draw_start_marker(frame, playlist.time, HEADER_WIDTH, size.height, tick);
        }
        if app.mode == PlayMode::Song {
            // The start marker stays put; the playhead only moves away from it while playing.
            if seeking.is_none() {
                timeline::draw_start_marker(frame, playlist.time, HEADER_WIDTH, size.height, app.song_start);
            }
            if app.playing {
                timeline::draw_playhead(frame, playlist.time, HEADER_WIDTH, size.height, app.position);
            }
        }
    }

    fn mouse_interaction(&self, state: &CanvasState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        let Some(p) = cursor.position_in(bounds) else { return mouse::Interaction::default() };
        match (state.drag, self.hit(p)) {
            (Some(Drag::Clips { .. } | Drag::Track { .. } | Drag::LoopMove { .. }), _) => mouse::Interaction::Grabbing,
            (Some(Drag::LoopEdge { .. }), _) => mouse::Interaction::ResizingHorizontally,
            _ if p.y < RULER_HEIGHT && let Some(part) = self.loop_at(p) => {
                if part.is_some() { mouse::Interaction::ResizingHorizontally } else { mouse::Interaction::Grab }
            }
            _ if (MUTE_WIDTH..HEADER_WIDTH).contains(&p.x) && p.y >= RULER_HEIGHT
                && (self.track_at(p.y) as usize) < self.app.project.playlist.tracks.len() => mouse::Interaction::Grab,
            (_, Some((_, Some(_)))) => mouse::Interaction::ResizingHorizontally,
            (_, Some(_)) => mouse::Interaction::Grab,
            _ if p.x < HEADER_WIDTH || p.y < RULER_HEIGHT => mouse::Interaction::Pointer,
            _ => mouse::Interaction::Crosshair,
        }
    }

    fn axes(&self, bounds: Rectangle) -> [canvas::Axis; 2] {
        let (playlist, project) = (self.state(), &self.app.project);
        let (width, height) = (bounds.width - HEADER_WIDTH, bounds.height - RULER_HEIGHT);
        // Some room past the end, to add to the song.
        let song = project.song_length() + project.signature.ticks_per_bar() * 4;
        [
            canvas::Axis::new(playlist.time.scroll, playlist.time.ticks(width.max(1.0)), song as f64, HEADER_WIDTH, width, false),
            canvas::Axis::new(playlist.top_track as f64, f64::from((height / playlist.track_height).max(1.0)), (project.playlist.tracks.len() + 2) as f64, RULER_HEIGHT, height, true),
        ]
    }

    fn show(&self, x: Option<f64>, y: Option<f64>) -> AppMessage {
        Message::Show { scroll: x, top: y }.into()
    }

    fn zoom(&self, steps: [f32; 2], at: Point, _: Rectangle) -> AppMessage {
        if steps[1] != 0.0 { return Message::ZoomTracks { steps: steps[1], y: at.y }.into(); }
        Message::View(self.state().time.zoom(steps[0], at.x - HEADER_WIDTH)).into()
    }

    fn fit(&self) -> AppMessage {
        Message::FitSong.into()
    }

    fn edge_scroll(&self, state: &CanvasState) -> [bool; 2] {
        match state.drag {
            Some(Drag::Clips { .. } | Drag::Box { .. }) => [true, true],
            Some(Drag::Ruler { .. } | Drag::LoopEdge { .. } | Drag::LoopMove { .. }) => [true, false],
            Some(Drag::Track { .. } | Drag::Mute { .. }) => [false, true],
            None => [false, false],
        }
    }

    fn hint(&self, state: &CanvasState, bounds: Rectangle, cursor: mouse::Cursor) -> String {
        let command = timeline::COMMAND;
        if let Some(drag) = state.drag {
            return match drag {
                Drag::Clips { .. } => "Hold Alt to move off the grid · Escape puts it back".into(),
                Drag::Track { .. } => "Drop to move the track and its clips · Escape cancels".into(),
                Drag::Mute { mute } => format!("Drag across more dots to {} them", if mute { "mute" } else { "unmute" }),
                Drag::Box { .. } => "Release to select the clips in the box · Escape cancels".into(),
                Drag::Ruler { .. } | Drag::LoopEdge { .. } | Drag::LoopMove { .. } => "Drag to set the loop · Escape cancels".into(),
            };
        }
        let Some(p) = cursor.position_in(bounds) else { return String::new() };
        if p.y < RULER_HEIGHT && p.x >= HEADER_WIDTH {
            return match self.loop_at(p) {
                Some(Some(_)) => "Drag to resize the loop · Right-click clears it".into(),
                Some(None) => "Drag to move the loop · Right-click clears it".into(),
                None if self.app.project.playlist.loop_range.is_some() => "Click to set where play starts · Drag to set a new loop · Right-click clears the loop".into(),
                None => "Click to set where play starts · Drag to set a loop".into(),
            };
        }
        if p.x < HEADER_WIDTH {
            if (self.track_at(p.y).max(0) as usize) >= self.app.project.playlist.tracks.len() || p.y < RULER_HEIGHT { return String::new(); }
            return if p.x < MUTE_WIDTH { "Click to mute the track · Drag to mute several".into() }
                else { "Click to select · Drag to reorder · Double-click to rename · Right-click for more".into() };
        }
        let modifiers = self.app.ui.modifiers;
        match self.hit(p) {
            Some(_) if modifiers.alt() => "Click to split the clip here".into(),
            Some(_) if modifiers.command() => "Click to add the clip to the selection or remove it".into(),
            Some(_) if modifiers.shift() => "Drag to copy the selected clips".into(),
            Some((_, Some(_))) if self.state().stretch_mode => "Drag to stretch audio or trim the clip".into(),
            Some((_, Some(_))) => "Drag to trim the clip".into(),
            Some(_) => "Drag to move · Shift+drag to copy · Alt+click to split · Double-click to open · Right-click for more".into(),
            None if modifiers.command() => "Drag to select clips".into(),
            None => format!("Click to place {} · {command}+drag to select · Drop WAV files to import", source_name(self.app, super::brush(self.app))),
        }
    }
}
