//! Note editor for the selected channel in the selected pattern.
//!
//! The mouse follows FL Studio, with Cmd for Ctrl on macOS (see
//! `timeline::box_select`). Left click places a note or drags notes; either
//! edge resizes. Right click deletes. Cmd+drag selects a box, Cmd+click
//! adds a note to the selection or removes it, Shift+drag copies the
//! selection, and Alt bypasses snapping. Clicking a key plays it and
//! selects the notes at that pitch; dragging along the keys selects a range.
//! Clicking in the ruler sets where pattern playback starts; dragging the
//! handle at the pattern end changes the length. Dragging across the
//! velocity lane paints velocities. Alt+Shift+scroll over a note changes its
//! velocity; other scrolling follows `timeline::Wheel`.

use daw_engine::song::{PlayMode, channel_node};
use daw_model::time::{Grid, Ticks};
use daw_model::{ChannelId, Note};
use rune::El;

use super::timeline::{self, Edge, Pick, RULER_HEIGHT, TimeView};
use super::pick_sized;
use crate::app::{App, Message as AppMessage};
use crate::input::{Key, Modifiers, key::Named};
use crate::ui::{canvas, icons, widgets::{self, Btn, Choice}};

mod roll;
use roll::Roll;
pub use roll::KEYS_WIDTH;

const MIN_KEY_HEIGHT: f32 = 6.0;
const MAX_KEY_HEIGHT: f32 = 40.0;

#[derive(Debug)]
pub struct State {
    pub time: TimeView,
    pub key_height: f32,
    /// Highest key shown at the top edge.
    pub top_key: i32,
    pub selected: Vec<usize>,
    /// Length for new notes; follows the last resized note.
    pub length: Ticks,
    originals: Vec<(usize, Note)>,
    drag_changed: bool,
    /// The edge being dragged, or `None` when moving notes.
    resizing: Option<Edge>,
    /// The drag moves copies, made on its first move.
    duplicate: bool,
    /// The selection before a drag along the keyboard, which adds to it.
    key_base: Vec<usize>,
    /// The node and key of the note held while the mouse button is down.
    pub sounding: Option<(u64, u8)>,
    /// The key of the note under the pointer when a move began; the held
    /// preview follows it up and down.
    grabbed_key: Option<u8>,
    clipboard: Vec<Note>,
    /// Draw other channels' notes in the pattern behind this channel's.
    pub ghosts: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            time: TimeView::new(64.0),
            key_height: 12.0,
            top_key: 84,
            selected: Vec::new(),
            length: daw_model::STEP_TICKS,
            originals: Vec::new(),
            drag_changed: false,
            resizing: None,
            duplicate: false,
            key_base: Vec::new(),
            sounding: None,
            grabbed_key: None,
            clipboard: Vec::new(),
            ghosts: true,
        }
    }
}

impl State {
    pub fn cancel_drag(&mut self) {
        self.originals.clear();
        self.drag_changed = false;
        self.duplicate = false;
        self.grabbed_key = None;
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    View(TimeView),
    ScrollKeys(i32),
    /// Start the view at a tick, a number of keys below the highest, or both.
    Show { scroll: Option<f64>, top: Option<f64> },
    /// Zoom and scroll so the whole pattern fits, with its notes in the middle.
    Fit,
    /// Escape during a drag: put the notes back.
    Cancel,
    /// Alt+scroll: key height, keeping the key under `y` in place.
    ZoomKeys { steps: f32, y: f32 },
    Add { start: Ticks, key: u8 },
    Draw(Ticks),
    /// Press on a note: pick it, then drag it, an edge of it, or copies.
    Begin { index: usize, edge: Option<Edge>, pick: Pick },
    Drag { ticks: f64, keys: i32, bypass: bool },
    End,
    Delete(usize),
    BoxSelect { from: (f64, i32), to: (f64, i32), additive: bool },
    /// Press or drag on the keyboard: play `key` and select the notes from
    /// `from` to `key`. `begin` marks the press; with `additive` the notes
    /// join the selection from before it.
    Keys { from: i32, key: i32, additive: bool, begin: bool },
    /// Mouse up on the keyboard: release the held key.
    KeysReleased,
    Velocity(usize, f32),
    /// Set the velocity of this channel's notes that sound at `tick`; a
    /// drag across the velocity lane is one undo step. `from` is where the
    /// drag was before, so a quick one paints the notes it jumped over.
    /// Where selected and other notes overlap, only the selected ones change.
    PaintVelocity { from: Option<(f64, f32)>, tick: f64, value: f32 },
    Grid(Grid),
    Length(Ticks),
    Channel(ChannelId),
    /// Show or hide other channels' notes.
    Ghosts,
    /// Drag of the end handle: move the pattern end to this tick, rounded to a bar.
    PatternEnd(f64),
    /// Click in the ruler: start pattern playback here.
    Seek(f64),
}

impl From<Message> for AppMessage {
    fn from(message: Message) -> Self {
        AppMessage::PianoRoll(message)
    }
}

fn notes(app: &App) -> &[Note] {
    match (app.project.pattern(app.selected_pattern), app.selected_channel) {
        (Some(pattern), Some(channel)) => pattern.notes(channel),
        _ => &[],
    }
}

fn notes_mut(app: &mut App) -> Option<&mut Vec<Note>> {
    let channel = app.selected_channel?;
    Some(app.project.pattern_mut(app.selected_pattern)?.notes_mut(channel))
}

/// Start playing `key` on the selected channel until `stop_preview`. A
/// note-off sent right after the note-on lands in the same audio block, so
/// most instruments would make no sound; the note is held while the mouse
/// button is down instead.
fn preview(app: &mut App, key: u8) {
    stop_preview(app);
    let Some(channel) = app.selected_channel.and_then(|c| app.project.channel(c)) else { return };
    let node = channel_node(&channel.source, channel.id);
    app.session.note(node, key, 0.8);
    app.piano_roll.sounding = Some((node, key));
}

/// Release the note `preview` started, if it still sounds.
fn stop_preview(app: &mut App) {
    if let Some((node, key)) = app.piano_roll.sounding.take() {
        app.session.note(node, key, 0.0);
    }
}

/// Note indices and held previews belong to the old channel and pattern.
pub(crate) fn target_changed(app: &mut App) {
    stop_preview(app);
    app.piano_roll.cancel_drag();
    app.piano_roll.selected.clear();
    roll::reveal_notes(app);
}

/// Sort notes by start and keep the selection pointing at the same notes.
fn sort(app: &mut App) {
    let selected = std::mem::take(&mut app.piano_roll.selected);
    let Some(notes) = notes_mut(app) else { return };
    let mut tagged: Vec<(bool, Note)> = notes.iter().enumerate().map(|(i, n)| (selected.contains(&i), *n)).collect();
    tagged.sort_by_key(|(_, n)| (n.start, n.key));
    *notes = tagged.iter().map(|(_, n)| *n).collect();
    app.piano_roll.selected = tagged.iter().enumerate().filter(|(_, (s, _))| *s).map(|(i, _)| i).collect();
    // Grow to fit notes just placed or moved past the end; notes already past
    // a shortened end stay there.
    let end = tagged.iter().filter(|(s, _)| *s).map(|(_, n)| n.end()).max().unwrap_or(0);
    let pattern = app.selected_pattern;
    if app.project.pattern(pattern).is_some_and(|p| end > p.length) {
        let length = app.project.bars_to(end);
        app.project.set_pattern_length(pattern, length);
    }
}

/// Copy the dragged notes in place and drag the copies instead, leaving the
/// originals where they were. One undo step covers the copy and the move.
fn copy_dragged(app: &mut App) {
    app.piano_roll.duplicate = false;
    let originals = std::mem::take(&mut app.piano_roll.originals);
    if !app.piano_roll.drag_changed { app.checkpoint_drag(); }
    app.piano_roll.drag_changed = true;
    let Some(notes) = notes_mut(app) else { return };
    let first = notes.len();
    notes.extend(originals.iter().map(|(_, n)| *n));
    app.piano_roll.originals = originals.iter().enumerate().map(|(i, (_, n))| (first + i, *n)).collect();
    app.piano_roll.selected = (first..first + originals.len()).collect();
}

fn begin_drag(app: &mut App) {
    app.piano_roll.cancel_drag();
    let notes = notes(app).to_vec();
    app.piano_roll.originals = app.piano_roll.selected.iter().filter_map(|&i| notes.get(i).map(|n| (i, *n))).collect();
}

pub fn update(app: &mut App, message: Message) {
    match message {
        Message::View(view) => app.piano_roll.time = view,
        Message::ZoomKeys { steps, y } => {
            let roll = &mut app.piano_roll;
            let rows = (y - RULER_HEIGHT).max(0.0);
            let key = roll.top_key as f32 - rows / roll.key_height;
            roll.key_height = timeline::zoom_height(roll.key_height, steps, MIN_KEY_HEIGHT, MAX_KEY_HEIGHT);
            roll.top_key = (key + rows / roll.key_height).round().clamp(0.0, 127.0) as i32;
        }
        Message::ScrollKeys(keys) => {
            let rows = roll::rows(app).unwrap_or(24.0).floor() as i32;
            app.piano_roll.top_key = (app.piano_roll.top_key + keys).clamp((rows - 1).clamp(0, 127), 127);
        }
        Message::Show { scroll, top } => {
            if let Some(scroll) = scroll { app.piano_roll.time.scroll = scroll.max(0.0); }
            if let Some(top) = top { app.piano_roll.top_key = (127.0 - top).round().clamp(0.0, 127.0) as i32; }
        }
        Message::Fit => roll::fit(app),
        Message::Cancel => {
            stop_preview(app);
            if app.piano_roll.drag_changed {
                // Undo forgets the selection; notes that only moved keep theirs.
                let (selected, count) = (app.piano_roll.selected.clone(), notes(app).len());
                if app.revert_edit() && notes(app).len() == count { app.piano_roll.selected = selected; }
            }
            app.piano_roll.cancel_drag();
        }
        Message::PatternEnd(tick) => {
            let bar = app.project.signature.ticks_per_bar();
            let length = ((tick / bar as f64).round().max(1.0) as Ticks) * bar;
            if app.project.pattern(app.selected_pattern).is_some_and(|p| p.length != length) {
                app.begin_edit();
                app.project.set_pattern_length(app.selected_pattern, length);
                app.edited();
            }
        }
        Message::Seek(tick) => {
            if app.mode != PlayMode::Pattern(app.selected_pattern) {
                app.stop_audio_recording();
                app.mode = PlayMode::Pattern(app.selected_pattern);
                app.refresh();
            }
            // Set the start marker; while playing, also jump there.
            app.pattern_start = timeline::marker_tick(tick, app.project.grid, app.project.signature) as f64;
            app.session.seek(app.pattern_start);
            app.position = app.pattern_start;
        }
        Message::Add { start, key } => {
            if app.selected_channel.is_none() {
                app.set_status("select a channel first");
                return;
            }
            app.checkpoint_drag();
            let length = app.piano_roll.length;
            let Some(notes) = notes_mut(app) else { return };
            notes.push(Note { start, length, key, velocity: 0.8 });
            let index = notes.len() - 1;
            app.piano_roll.selected = vec![index];
            app.piano_roll.resizing = None;
            begin_drag(app);
            app.piano_roll.drag_changed = true;
            app.piano_roll.grabbed_key = Some(key);
            preview(app, key);
            app.edited();
        }
        Message::Draw(length) => {
            // The press already added the note and checkpointed this gesture.
            let Some(&(index, _)) = app.piano_roll.originals.first() else { return };
            let Some(note) = notes_mut(app).and_then(|notes| notes.get_mut(index)) else { return };
            if note.length == length { return; }
            note.length = length;
            app.piano_roll.length = length;
            app.edited();
        }
        Message::Begin { index, edge, pick } => {
            timeline::pick(&mut app.piano_roll.selected, index, pick);
            app.piano_roll.resizing = edge;
            begin_drag(app);
            app.piano_roll.duplicate = pick == Pick::Duplicate && edge.is_none();
            if let Some(note) = notes(app).get(index).copied()
                && edge.is_none()
            {
                app.piano_roll.grabbed_key = Some(note.key);
                preview(app, note.key);
            }
        }
        Message::Drag { ticks, keys, bypass } => {
            let (grid, signature) = (app.project.grid, app.project.signature);
            let delta = timeline::snap_delta(ticks, grid, signature, bypass);
            let min_length = grid.step(signature).filter(|_| !bypass).unwrap_or(10);
            if app.piano_roll.duplicate && (delta != 0 || keys != 0) {
                copy_dragged(app);
            }
            // At the pattern start or the last key the whole group stops, so
            // the notes keep their distances.
            let group = app.piano_roll.originals.iter().map(|(_, n)| n);
            let shift = delta.max(-(group.clone().map(|n| n.start).min().unwrap_or(0) as i64));
            let (low, high) = group.fold((127, 0), |(low, high), n| (low.min(i32::from(n.key)), high.max(i32::from(n.key))));
            let keys = if low <= high { keys.clamp(-low, 127 - high) } else { keys };
            // The held preview follows the grabbed note to its new pitch.
            if let Some(grabbed) = app.piano_roll.grabbed_key {
                let key = (i32::from(grabbed) + keys).clamp(0, 127) as u8;
                if app.piano_roll.sounding.is_some_and(|(_, held)| held != key) { preview(app, key); }
            }
            let originals = app.piano_roll.originals.clone();
            let resizing = app.piano_roll.resizing;
            let mut changed = Vec::new();
            for (index, original) in originals {
                let mut note = original;
                match resizing {
                    Some(Edge::End) => note.length = (original.length as i64 + delta).max(min_length as i64) as Ticks,
                    Some(Edge::Start) => {
                        // The end stays put; the start stays before it.
                        let end = original.end() as i64;
                        let start = (original.start as i64 + delta).min(end - min_length as i64).min(end - 1).max(0);
                        note.start = start as Ticks;
                        note.length = (end - start) as Ticks;
                    }
                    None => {
                        note.start = (original.start as i64 + shift) as Ticks;
                        note.key = (i32::from(original.key) + keys) as u8;
                    }
                }
                if notes(app).get(index).is_some_and(|old| *old != note) { changed.push((index, note)); }
            }
            if changed.is_empty() { return; }
            if !app.piano_roll.drag_changed { app.checkpoint_drag(); }
            app.piano_roll.drag_changed = true;
            if resizing.is_some() { app.piano_roll.length = changed.last().unwrap().1.length; }
            if let Some(notes) = notes_mut(app) {
                for (index, note) in changed { notes[index] = note; }
            }
            app.edited();
        }
        Message::KeysReleased => stop_preview(app),
        Message::End => {
            stop_preview(app);
            if app.piano_roll.drag_changed { sort(app); app.edited(); }
            app.piano_roll.cancel_drag();
        }
        Message::Delete(index) => {
            app.checkpoint();
            if let Some(notes) = notes_mut(app)
                && index < notes.len()
            {
                notes.remove(index);
            }
            app.piano_roll.selected.clear();
            app.edited();
        }
        Message::BoxSelect { from, to, additive } => {
            let (t0, t1) = (from.0.min(to.0), from.0.max(to.0));
            let (k0, k1) = (from.1.min(to.1), from.1.max(to.1));
            let hits: Vec<usize> = notes(app)
                .iter()
                .enumerate()
                .filter(|(_, n)| (n.end() as f64) > t0 && (n.start as f64) < t1 && (k0..=k1).contains(&i32::from(n.key)))
                .map(|(i, _)| i)
                .collect();
            let selected = &mut app.piano_roll.selected;
            if !additive {
                selected.clear();
            }
            for hit in hits {
                if !selected.contains(&hit) {
                    selected.push(hit);
                }
            }
        }
        Message::Keys { from, key, additive, begin } => {
            if begin {
                app.piano_roll.key_base = if additive { app.piano_roll.selected.clone() } else { Vec::new() };
            }
            let (low, high) = (from.min(key), from.max(key));
            let mut selected = app.piano_roll.key_base.clone();
            for (index, _) in notes(app).iter().enumerate().filter(|(_, n)| (low..=high).contains(&i32::from(n.key))) {
                if !selected.contains(&index) { selected.push(index); }
            }
            app.piano_roll.selected = selected;
            preview(app, key.clamp(0, 127) as u8);
        }
        Message::Velocity(index, delta) => {
            app.checkpoint();
            let mut shown = None;
            if let Some(note) = notes_mut(app).and_then(|n| n.get_mut(index)) {
                note.velocity = (note.velocity + delta).clamp(0.01, 1.0);
                shown = Some(note.velocity);
            }
            if let Some(velocity) = shown {
                app.set_status(format!("velocity {:.0}%", velocity * 100.0));
            }
            app.edited();
        }
        Message::PaintVelocity { from, tick, value } => {
            let selected: Vec<(f64, f64)> = app.piano_roll.selected.iter().filter_map(|&i| notes(app).get(i))
                .map(|n| (n.start as f64, n.end() as f64)).collect();
            let paint = |(index, note): (usize, &Note)| -> Option<(usize, f32)> {
                let (start, end) = (note.start as f64, note.end() as f64);
                let new = match from {
                    _ if start <= tick && tick < end => value,
                    Some((past, old)) if past != tick && (past.min(tick)..past.max(tick)).contains(&start) =>
                        old + (value - old) * ((start - past) / (tick - past)) as f32,
                    _ => return None,
                };
                let covered = selected.iter().any(|&(a, b)| a <= start && start < b || a <= tick && tick < b && start <= tick && tick < end);
                let free = !covered || app.piano_roll.selected.contains(&index);
                (free && note.velocity != new).then_some((index, new))
            };
            let changed: Vec<(usize, f32)> = notes(app).iter().enumerate().filter_map(paint).collect();
            if changed.is_empty() { return; }
            app.begin_edit();
            if let Some(notes) = notes_mut(app) {
                for (index, velocity) in changed { notes[index].velocity = velocity; }
            }
            app.set_status(format!("velocity {:.0}%", value * 100.0));
            app.edited();
        }
        Message::Grid(grid) => app.project.grid = grid,
        Message::Length(length) => app.piano_roll.length = length.max(1),
        Message::Channel(id) => super::channel_rack::select(app, id),
        Message::Ghosts => app.piano_roll.ghosts = !app.piano_roll.ghosts,
    }
}

/// Delete the selected notes. Returns false when nothing is selected.
pub fn delete_selected(app: &mut App) -> bool {
    if app.piano_roll.selected.is_empty() {
        return false;
    }
    app.checkpoint();
    let mut selected = std::mem::take(&mut app.piano_roll.selected);
    selected.sort_unstable();
    if let Some(notes) = notes_mut(app) {
        for index in selected.into_iter().rev() {
            if index < notes.len() {
                notes.remove(index);
            }
        }
    }
    app.edited();
    true
}

/// Keys handled while the piano roll has focus. Returns false when unused.
pub fn key(app: &mut App, key: &Key, modifiers: Modifiers) -> bool {
    let count = notes(app).len();
    match key {
        Key::Character(c) if c.as_str() == "q" && modifiers.is_empty() => {
            let (grid, signature) = (app.project.grid, app.project.signature);
            let selected = app.piano_roll.selected.clone();
            app.checkpoint();
            if let Some(notes) = notes_mut(app) {
                for (index, note) in notes.iter_mut().enumerate() {
                    if selected.is_empty() || selected.contains(&index) {
                        note.start = grid.snap(note.start, signature);
                    }
                }
            }
            sort(app);
            app.set_status(format!("quantized to {}", grid.label()));
            app.edited();
        }
        Key::Character(c) if modifiers.command() && c.as_str() == "a" => app.piano_roll.selected = (0..count).collect(),
        Key::Character(c) if modifiers.command() && c.as_str() == "c" => {
            let notes = notes(app);
            app.piano_roll.clipboard = app.piano_roll.selected.iter().filter_map(|&i| notes.get(i).copied()).collect();
        }
        Key::Character(c) if modifiers.command() && (c.as_str() == "v" || c.as_str() == "d") => {
            let source: Vec<Note> = if c.as_str() == "d" {
                let notes = notes(app);
                app.piano_roll.selected.iter().filter_map(|&i| notes.get(i).copied()).collect()
            } else {
                app.piano_roll.clipboard.clone()
            };
            let (Some(first), Some(last)) = (source.iter().map(|n| n.start).min(), source.iter().map(Note::end).max()) else {
                return true;
            };
            let bar = app.project.signature.ticks_per_bar();
            // Duplicate lands after the selection, rounded to its bar span.
            let shift = (last - first).div_ceil(bar).max(1) * bar;
            let offset = if c.as_str() == "d" { shift as i64 } else { app.project.grid.snap_floor(app.position as Ticks, app.project.signature) as i64 - first as i64 };
            app.checkpoint();
            let Some(notes) = notes_mut(app) else { return true };
            let start = notes.len();
            notes.extend(source.iter().map(|n| Note { start: (n.start as i64 + offset).max(0) as Ticks, ..*n }));
            let end = notes.len();
            app.piano_roll.selected = (start..end).collect();
            sort(app);
            app.edited();
        }
        Key::Named(named @ (Named::ArrowLeft | Named::ArrowRight | Named::ArrowUp | Named::ArrowDown))
            if !app.piano_roll.selected.is_empty() =>
        {
            let step = app.project.grid.step(app.project.signature).unwrap_or(daw_model::STEP_TICKS) as f64;
            let octave = if modifiers.shift() { 12 } else { 1 };
            let (ticks, keys) = match named {
                Named::ArrowLeft => (-step, 0),
                Named::ArrowRight => (step, 0),
                Named::ArrowUp => (0.0, octave),
                _ => (0.0, -octave),
            };
            app.piano_roll.resizing = None;
            begin_drag(app);
            update(app, Message::Drag { ticks, keys, bypass: false });
            update(app, Message::End);
        }
        _ => return false,
    }
    true
}

pub fn instrument_picker(app: &App, key: &str, width: f32) -> El {
    let pattern = app.project.pattern(app.selected_pattern);
    let current = app.selected_channel.and_then(|id| app.project.channel(id)).map(|c| c.name.clone());
    let choices = app.project.channels.iter().map(|channel| {
        let id = channel.id;
        let count = pattern.map_or(0, |p| p.notes(id).len());
        let mut choice = Choice::new(channel.name.clone(), Message::Channel(id), Some(id) == app.selected_channel);
        choice.detail = Some(if count == 1 { "1 note".into() } else { format!("{count} notes") });
        choice
    }).collect();
    widgets::select_with(key, current, "Instrument", choices, width, Some("Choose the instrument to edit in this pattern".into()))
}

/// Duration is independent of snap: short notes can start on a coarse grid.
pub fn length_picker(app: &App, key: &str) -> El {
    let length = app.piano_roll.length;
    // Prefer musical fractions for drawn spans that aren't presets, e.g. 7/16.
    let whole = Ticks::from(daw_model::time::TICKS_PER_BEAT) * 4;
    let mut current = [1, 2, 4, 8, 16, 32, 64].into_iter().find_map(|den| {
        let step = whole / den;
        length.is_multiple_of(step).then(|| format!("{}/{den}", length / step))
    }).unwrap_or_else(|| format!("{length}t"));
    let choices = Grid::CHOICES.into_iter().filter_map(|grid| {
        let ticks = grid.step(app.project.signature)?;
        let chosen = ticks == length;
        if chosen { current = grid.label(); }
        Some(Choice::new(grid.label(), Message::Length(ticks), chosen))
    }).collect();
    let picker = widgets::select(key, Some(current), "Length", choices, 72.0);
    super::help(super::labeled("Length", picker), format!("New note length: {length} ticks. Drag to draw a different length."))
}

/// The toggle for other channels' notes.
pub fn ghosts_toggle(app: &App) -> El {
    super::help(
        super::toggle("Ghost notes", app.piano_roll.ghosts, Message::Ghosts.into()),
        "Show other channels' notes in this pattern. Click one to edit its channel, or Shift-click to layer a note.",
    )
}

pub fn toolbar(app: &App) -> El {
    super::bar(vec![
        super::help(super::tool("Fit", Message::Fit.into()), "Zoom to show the whole pattern"),
        instrument_picker(app, "roll-tools-instrument", 150.0),
        length_picker(app, "roll-tools-length"),
        ghosts_toggle(app),
        super::labeled("Snap", pick_sized("roll-snap", Grid::CHOICES.to_vec(), Some(app.project.grid), "Snap", 0.0, |g| Message::Grid(g).into())),
    ])
}

pub fn view(app: &App, focused: bool) -> El {
    let canvas = canvas::view(app, "piano-roll", move |app| Box::new(Roll { app, focused }));
    let empty = app.project.pattern(app.selected_pattern).is_some_and(|p| p.lanes.iter().all(|l| l.notes.is_empty()));
    let channel = app.selected_channel.and_then(|id| app.project.channel(id));
    let Some(channel) = channel else {
        return super::empty_state("Choose an instrument", &["Add a synth or load a sample to start drawing notes.".into()], vec![
            Btn::new("Synth").icon(&icons::PLUS).build(super::channel_rack::Message::AddSynth),
            Btn::new("Sample").icon(&icons::PLUS).build(super::channel_rack::Message::AddSampler),
        ]);
    };
    // Keep the same canvas path when the hint disappears so Rune keeps
    // pointer capture throughout the first drag on a blank pattern.
    let editor = rune::el().w_full().h_full().child(canvas);
    if !empty || matches!(app.ui.pointer, Some(("piano-roll", _))) { return editor; }
    let lines = vec![
        format!("Click to place a note for {}. Drag to set its length.", channel.name),
        format!("Right-click a note to delete it. {}+drag selects; Shift+drag copies.", timeline::COMMAND),
    ];
    let hint = super::empty_state("Empty pattern", &lines, Vec::new());
    // Presses pass through the hint to the canvas.
    editor.child(hint.absolute(0.0, 0.0).w_full().h_full().inert())
}
