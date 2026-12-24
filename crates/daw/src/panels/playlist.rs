//! Song arrangement: pattern, automation, and audio clips on tracks.
//!
//! The mouse follows FL Studio, with Cmd for Ctrl on macOS (see
//! `timeline::box_select`). Left click places the brush clip or drags clips
//! (either edge trims), double click opens a clip, right click opens its
//! menu. Cmd+drag selects a box, Cmd+click adds a clip to the selection or
//! removes it, Shift+drag copies the selection, Alt bypasses snapping, and
//! Alt click splits a clip. Click a track name to select it, drag it to
//! reorder, or double click it to rename; click its dot to mute it, or drag
//! down the dots to mute several; right click it for its menu. In the
//! ruler, click seeks, drag sets the loop, dragging the loop's strip moves
//! it, dragging an end of it resizes it, and right click clears it. Arrow
//! keys nudge the selected clips. WAV files land where they are dropped.

use std::path::PathBuf;

use daw_engine::song::PlayMode;
use daw_model::time::{Grid, Ticks};
use daw_model::{AudioEdit, Clip, ClipId, ClipSource, Source};
use rune::{El, col, row};

use super::timeline::{self, Pick, RULER_HEIGHT, TimeView};
pub use super::timeline::Edge;
use super::{label, pick_sized, tool, toggle};
use crate::app::audio::audio_ticks;
use crate::app::{App, Message as AppMessage};
use crate::input::{Key, Modifiers, Point, key::Named};
use crate::keys::Action;
use crate::theme::C;
use crate::ui::{self, canvas, icons, widgets::{self, Btn, Choice, Slider}};

mod arrangement;
use arrangement::Arrangement;
pub use arrangement::HEADER_WIDTH;

const MIN_TRACK_HEIGHT: f32 = 16.0;
const MAX_TRACK_HEIGHT: f32 = 120.0;

#[derive(Debug)]
pub struct State {
    pub time: TimeView,
    pub track_height: f32,
    pub top_track: usize,
    pub selected: Vec<ClipId>,
    pub selected_track: Option<usize>,
    /// What a click on empty space places.
    pub brush: Option<ClipSource>,
    originals: Vec<Clip>,
    pub drag_preview: Vec<Clip>,
    drag_added: bool,
    /// The edge being dragged, or `None` when moving clips.
    resizing: Option<Edge>,
    /// The drag moves copies; the originals stay where they are.
    pub duplicating: bool,
    clipboard: Vec<Clip>,
    pub stretch_mode: bool,
    /// Slider preview; audio is prepared only when the drag ends.
    pub pitch_edit: Option<(Vec<ClipId>, f32)>,
    pub audio_text: Option<AudioText>,
}

#[derive(Debug, Clone, Copy)]
pub enum AudioField { Pitch, Cents, Stretch }

#[derive(Debug)]
pub struct AudioText {
    clip: ClipId,
    pitch: String,
    cents: String,
    stretch: String,
}

impl AudioText {
    fn new(clip: &Clip) -> Self {
        Self { clip: clip.id, pitch: clip.audio.semitones.trunc().to_string(),
            cents: format!("{:.3}", (clip.audio.semitones - clip.audio.semitones.trunc()) * 100.0), stretch: clip.audio.stretch.to_string() }
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            time: TimeView::new(20.0),
            track_height: 30.0,
            top_track: 0,
            selected: Vec::new(),
            selected_track: None,
            brush: None,
            originals: Vec::new(),
            drag_preview: Vec::new(),
            drag_added: false,
            resizing: None,
            duplicating: false,
            clipboard: Vec::new(),
            stretch_mode: false,
            pitch_edit: None,
            audio_text: None,
        }
    }
}

impl State {
    pub fn cancel_drag(&mut self) {
        self.originals.clear();
        self.drag_preview.clear();
        self.drag_added = false;
        self.duplicating = false;
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    /// Zoom and scroll so the whole song fits the playlist.
    FitSong,
    SelectClip(ClipId),
    Duplicate,
    DeleteSelection,
    MakeUnique,
    Consolidate,
    Reverse,
    AudioPitch(f32),
    AudioPitchDone,
    AudioStretch(f64),
    AudioText(AudioField, String),
    AudioApply(AudioField),
    AudioReset(AudioField),
    StretchMode,
    MuteSelection,
    View(TimeView),
    ScrollTracks(i32),
    /// Start the view at a tick, a track, or both, from the scroll bars.
    Show { scroll: Option<f64>, top: Option<f64> },
    /// WAV files dropped on the tracks: one clip per file, from `track` down.
    Drop { paths: Vec<PathBuf>, start: Ticks, track: usize },
    /// Escape during a drag: put the clips back.
    Cancel,
    /// Alt+scroll: track height, keeping the track under `y` in place.
    ZoomTracks { steps: f32, y: f32 },
    Add { start: Ticks, track: usize },
    /// Press on a clip: pick it, then drag it, an edge of it, or copies.
    Begin { id: ClipId, edge: Option<Edge>, pick: Pick },
    Drag { ticks: f64, tracks: i32, bypass: bool },
    End,
    Split(ClipId, f64),
    Open(ClipId),
    BoxSelect { from: (f64, usize), to: (f64, usize), additive: bool },
    Seek(f64),
    Loop(Option<(f64, f64)>),
    Mute(usize),
    SelectTrack(usize),
    MoveTrack { from: usize, to: usize },
    AddTrack,
    DeleteTrack,
    Brush(ClipSource),
    Grid(Grid),
}

impl From<Message> for AppMessage {
    fn from(message: Message) -> Self {
        AppMessage::Playlist(message)
    }
}

fn brush(app: &App) -> ClipSource {
    app.playlist.brush.unwrap_or(ClipSource::Pattern(app.selected_pattern))
}

fn select_source(app: &mut App, source: ClipSource) {
    if let ClipSource::Pattern(id) = source {
        app.select_pattern(id);
    } else {
        app.playlist.brush = Some(source);
    }
}

fn source_name(app: &App, source: ClipSource) -> String {
    match source {
        ClipSource::Pattern(id) => app.project.pattern(id).map(|p| p.name.clone()).unwrap_or_default(),
        ClipSource::Automation(id) => app.project.automation_clip(id).map(|a| a.name.clone()).unwrap_or_default(),
        ClipSource::Audio(id) => app.project.channel(id).map(|c| c.name.clone()).unwrap_or_default(),
    }
}

/// Position within an automation clip's envelope of `length` ticks at
/// `tick` ticks into its looping playback. The end of each loop maps to the
/// envelope's end, not the next loop's start, so a clip that is exactly one
/// loop long ends on its last value.
fn loop_tick(tick: f64, length: f64) -> f64 {
    if tick <= length {
        return tick.max(0.0);
    }
    let wrapped = tick % length;
    if wrapped == 0.0 { length } else { wrapped }
}

fn begin_drag(app: &mut App) {
    app.playlist.cancel_drag();
    let selected = &app.playlist.selected;
    app.playlist.originals = app.project.playlist.clips.iter().filter(|c| selected.contains(&c.id)).cloned().collect();
}

pub(crate) fn grow_tracks(app: &mut App, needed: usize) {
    while app.project.playlist.tracks.len() < needed {
        let number = app.project.playlist.tracks.len() + 1;
        app.project.playlist.tracks.push(daw_model::Track { name: format!("track {number}"), mute: false });
    }
}

pub fn update(app: &mut App, message: Message) {
    match message {
        Message::SelectClip(id) => {
            if !app.project.playlist.clips.iter().any(|c| c.id == id) { return; }
            if !app.playlist.selected.contains(&id) { app.playlist.selected = vec![id]; }
            app.playlist.selected_track = None;
        }
        Message::Duplicate => {
            begin_drag(app);
            let source = std::mem::take(&mut app.playlist.originals);
            let (Some(first), Some(last)) = (source.iter().map(|c| c.start).min(), source.iter().map(Clip::end).max()) else { return };
            paste(app, source, (last - first) as i64);
        }
        Message::DeleteSelection => { delete_selected(app); }
        Message::MakeUnique => {
            let selected = app.playlist.selected.clone();
            if selected.is_empty() { app.set_status("select clips to make unique"); return; }
            app.checkpoint();
            for id in selected {
                if let Some(source) = app.project.make_unique(id) {
                    select_source(app, source);
                }
            }
            app.edited();
            app.set_status("selected clips now have independent sources");
        }
        Message::Consolidate => {
            if let Err(error) = app.consolidate_selection() { app.set_status(format!("consolidation failed: {error}")); }
        }
        Message::StretchMode => app.playlist.stretch_mode = !app.playlist.stretch_mode,
        Message::MuteSelection => {
            if app.playlist.selected.is_empty() { return; }
            app.checkpoint();
            for clip in &mut app.project.playlist.clips {
                if app.playlist.selected.contains(&clip.id) { clip.muted = !clip.muted; }
            }
            app.edited();
        }
        Message::AudioPitch(value) => {
            if !AudioEdit::SEMITONES.contains(&value) { return; }
            match &mut app.playlist.pitch_edit {
                Some((_, pitch)) => *pitch = value,
                None => {
                    let selected: Vec<_> = app.project.playlist.clips.iter()
                        .filter(|c| app.playlist.selected.contains(&c.id) && matches!(c.source, ClipSource::Audio(_)))
                        .map(|c| c.id).collect();
                    if !selected.is_empty() { app.playlist.pitch_edit = Some((selected, value)); }
                }
            }
        }
        Message::AudioPitchDone => {
            let Some((selected, pitch)) = app.playlist.pitch_edit.take() else { return };
            if !app.project.playlist.clips.iter().any(|c| selected.contains(&c.id)
                && matches!(c.source, ClipSource::Audio(_)) && c.audio.semitones != pitch) { return; }
            app.checkpoint();
            app.playlist.audio_text = None;
            for clip in &mut app.project.playlist.clips {
                if selected.contains(&clip.id) && matches!(clip.source, ClipSource::Audio(_)) {
                    clip.audio.semitones = pitch;
                }
            }
            app.edited();
        }
        Message::Reverse | Message::AudioStretch(_) => {
            if let Message::AudioStretch(value) = message
                && !AudioEdit::STRETCH.contains(&value) { return; }
            let changed = app.project.playlist.clips.iter().any(|c| app.playlist.selected.contains(&c.id)
                && matches!(c.source, ClipSource::Audio(_)) && match message {
                    Message::AudioStretch(value) => c.audio.stretch != value,
                    _ => true,
                });
            if !changed { return; }
            app.begin_edit();
            app.playlist.audio_text = None;
            for clip in &mut app.project.playlist.clips {
                if !app.playlist.selected.contains(&clip.id) || !matches!(clip.source, ClipSource::Audio(_)) { continue; }
                match message {
                    Message::Reverse => clip.audio.reverse = !clip.audio.reverse,
                    Message::AudioStretch(value) => {
                        let ratio = value / clip.audio.stretch;
                        clip.length = (clip.length as f64 * ratio).round().max(1.0) as Ticks;
                        clip.offset = (clip.offset as f64 * ratio).round() as Ticks;
                        clip.audio.stretch = value;
                    }
                    _ => unreachable!(),
                }
            }
            app.edited();
            let _ = app.update(AppMessage::EndEdit);
        }
        Message::AudioText(field, value) => {
            let Some(clip) = app.project.playlist.clips.iter().find(|c| app.playlist.selected.contains(&c.id) && matches!(c.source, ClipSource::Audio(_))) else { return };
            if app.playlist.audio_text.as_ref().is_none_or(|text| text.clip != clip.id) { app.playlist.audio_text = Some(AudioText::new(clip)); }
            let text = app.playlist.audio_text.as_mut().unwrap();
            match field { AudioField::Pitch => text.pitch = value, AudioField::Cents => text.cents = value, AudioField::Stretch => text.stretch = value }
        }
        Message::AudioApply(field) => {
            let Some(text) = app.playlist.audio_text.as_ref() else { return };
            if !app.playlist.selected.contains(&text.clip) { app.playlist.audio_text = None; return; }
            match field {
                AudioField::Stretch => {
                    let Ok(value) = text.stretch.trim().parse::<f64>() else { app.set_status("stretch must be a number"); return };
                    let value = match AudioEdit::check_stretch(value) {
                        Ok(value) => value,
                        Err(error) => { app.set_status(error); return; }
                    };
                    update(app, Message::AudioStretch(value));
                }
                _ => {
                    let parsed = text.pitch.trim().parse::<f32>().ok().zip(text.cents.trim().parse::<f32>().ok());
                    let Some((pitch, cents)) = parsed else { app.set_status("pitch and cents must be numbers"); return };
                    let value = pitch + cents / 100.0;
                    let value = match AudioEdit::check_semitones(value) {
                        Ok(value) => value,
                        Err(error) => { app.set_status(format!("combined {error}")); return; }
                    };
                    update(app, Message::AudioPitch(value));
                    update(app, Message::AudioPitchDone);
                }
            }
            app.playlist.audio_text = None;
        }
        Message::AudioReset(field) => {
            match field {
                AudioField::Stretch => update(app, Message::AudioStretch(1.0)),
                AudioField::Pitch => { update(app, Message::AudioPitch(0.0)); update(app, Message::AudioPitchDone); }
                AudioField::Cents => {
                    let Some(clip) = app.project.playlist.clips.iter().find(|c| app.playlist.selected.contains(&c.id) && matches!(c.source, ClipSource::Audio(_))) else { return };
                    update(app, Message::AudioPitch(clip.audio.semitones.trunc()));
                    update(app, Message::AudioPitchDone);
                }
            }
            app.playlist.audio_text = None;
        }
        Message::View(view) => app.playlist.time = view,
        Message::ZoomTracks { steps, y } => {
            let count = app.project.playlist.tracks.len().max(1);
            let playlist = &mut app.playlist;
            let rows = (y - RULER_HEIGHT).max(0.0);
            let track = playlist.top_track as f32 + rows / playlist.track_height;
            playlist.track_height = timeline::zoom_height(playlist.track_height, steps, MIN_TRACK_HEIGHT, MAX_TRACK_HEIGHT);
            playlist.top_track = (track - rows / playlist.track_height).round().clamp(0.0, (count - 1) as f32) as usize;
        }
        Message::ScrollTracks(tracks) => {
            let top = app.playlist.top_track as i32 + tracks;
            app.playlist.top_track = top.clamp(0, app.project.playlist.tracks.len().saturating_sub(1) as i32) as usize;
        }
        Message::Show { scroll, top } => {
            if let Some(scroll) = scroll { app.playlist.time.scroll = scroll.max(0.0); }
            if let Some(top) = top { app.playlist.top_track = top.max(0.0).round() as usize; }
        }
        Message::Drop { paths, start, track } => app.drop_audio(&paths, start, track),
        Message::Cancel => {
            // Only placing a clip changes the project before the release.
            if app.playlist.drag_added && app.revert_edit() { app.playlist.selected.clear(); }
            app.playlist.cancel_drag();
        }
        Message::Add { start, track } => {
            let brush = brush(app);
            app.checkpoint_drag();
            grow_tracks(app, track + 1);
            let id = match brush {
                ClipSource::Audio(channel) => {
                    let length = app.audio_seconds(channel)
                        .map_or(app.project.signature.ticks_per_bar(), |seconds| audio_ticks(&app.project.tempo_map(), start as f64, seconds));
                    app.project.add_audio_clip(track, start, channel, length)
                }
                _ => app.project.add_clip(track, start, brush),
            };
            app.playlist.selected = vec![id];
            app.playlist.resizing = None;
            begin_drag(app);
            app.playlist.drag_added = true;
            app.edited();
        }
        Message::Begin { id, edge, pick } => {
            timeline::pick(&mut app.playlist.selected, id, pick);
            if pick == Pick::Replace && edge.is_none()
                && let Some(clip) = app.project.playlist.clips.iter().find(|c| c.id == id)
            {
                select_source(app, clip.source);
            }
            app.playlist.resizing = edge;
            begin_drag(app);
            app.playlist.duplicating = pick == Pick::Duplicate && edge.is_none();
        }
        Message::Drag { ticks, tracks, bypass } => {
            let (grid, signature) = (app.project.grid, app.project.signature);
            let delta = timeline::snap_delta(ticks, grid, signature, bypass);
            let min_length = grid.step(signature).filter(|_| !bypass).unwrap_or(10);
            let originals = app.playlist.originals.clone();
            // At the song start or the first track the whole group stops, so
            // the clips keep their distances.
            let shift = delta.max(-(originals.iter().map(|c| c.start).min().unwrap_or(0) as i64));
            let tracks = tracks.max(-(originals.iter().map(|c| c.track).min().unwrap_or(0) as i32));
            let tempo = app.project.tempo_map();
            let mut preview = Vec::with_capacity(originals.len());
            let resizing = app.playlist.resizing;
            for original in originals {
                // Audio clips end where their file does.
                let file_end = match original.source {
                    ClipSource::Audio(channel) => app.audio_seconds(channel)
                        .map(|seconds| audio_ticks(&tempo, original.start as f64 - original.offset as f64, seconds * original.audio.stretch)),
                    _ => None,
                };
                let mut clip = original.clone();
                if app.playlist.stretch_mode && matches!(original.source, ClipSource::Audio(_)) && resizing.is_some() {
                    let length = match resizing {
                        Some(Edge::End) => (original.length as i64 + delta).max(min_length as i64) as Ticks,
                        _ => (original.length as i64 - delta.clamp(-(original.start as i64), original.length as i64 - 1)).max(min_length as i64) as Ticks,
                    };
                    let ratio = length as f64 / original.length.max(1) as f64;
                    let stretch = original.audio.stretch * ratio;
                    if AudioEdit::STRETCH.contains(&stretch) {
                        clip.audio.stretch = stretch;
                        clip.offset = (original.offset as f64 * ratio).round() as Ticks;
                        clip.length = length;
                        if resizing == Some(Edge::Start) { clip.start = original.end().saturating_sub(length); }
                    }
                    preview.push(clip);
                    continue;
                }
                match resizing {
                    Some(Edge::End) => {
                        let length = (original.length as i64 + delta).max(min_length as i64) as Ticks;
                        clip.length = file_end.map_or(length, |end| length.min(end.saturating_sub(original.offset).max(1)));
                    }
                    Some(Edge::Start) => {
                        // The start cannot go before the song or the source's start.
                        let earliest = -(original.offset.min(original.start) as i64);
                        let latest = (original.length as i64 - min_length as i64).max(0);
                        let delta = delta.clamp(earliest, latest);
                        clip.start = (original.start as i64 + delta) as Ticks;
                        clip.offset = (original.offset as i64 + delta) as Ticks;
                        clip.length = (original.length as i64 - delta) as Ticks;
                    }
                    None => {
                        clip.start = (original.start as i64 + shift) as Ticks;
                        clip.track = (original.track as i32 + tracks) as usize;
                    }
                }
                preview.push(clip);
            }
            app.playlist.drag_preview = preview;
        }
        Message::End => {
            let preview = std::mem::take(&mut app.playlist.drag_preview);
            let changed = preview.iter().any(|c| app.project.playlist.clips.iter().any(|old| old.id == c.id && old != c));
            if changed && app.playlist.duplicating {
                // The copies land where the drag left them.
                paste(app, preview, 0);
            } else if changed {
                if !app.playlist.drag_added { app.checkpoint(); }
                let tracks = preview.iter().map(|c| c.track + 1).max().unwrap_or(0);
                grow_tracks(app, tracks);
                for clip in preview {
                    if let Some(old) = app.project.playlist.clips.iter_mut().find(|c| c.id == clip.id) { *old = clip; }
                }
                app.edited();
            }
            app.playlist.cancel_drag();
        }
        Message::Split(id, tick) => {
            let (grid, signature) = (app.project.grid, app.project.signature);
            let at = grid.snap(tick.max(0.0) as Ticks, signature);
            let Some(index) = app.project.playlist.clips.iter().position(|c| c.id == id) else { return };
            let clip = app.project.playlist.clips[index].clone();
            if at <= clip.start || at >= clip.end() {
                return;
            }
            app.checkpoint();
            app.project.playlist.clips[index].length = at - clip.start;
            let new = app.project.add_clip(clip.track, at, clip.source);
            if let Some(right) = app.project.playlist.clips.iter_mut().find(|c| c.id == new) {
                right.length = clip.end() - at;
                right.offset = clip.offset + (at - clip.start);
                right.audio = clip.audio;
                right.muted = clip.muted;
            }
            app.playlist.selected = vec![new];
            app.edited();
        }
        Message::Open(id) => {
            let Some(clip) = app.project.playlist.clips.iter().find(|c| c.id == id) else { return };
            let source = clip.source;
            select_source(app, source);
            match source {
                ClipSource::Pattern(_) => app.show_panel(daw_model::layout::Panel::PianoRoll),
                ClipSource::Automation(automation) => app.open_automation(automation),
                ClipSource::Audio(channel) => {
                    super::channel_rack::select(app, channel);
                    app.show_panel(daw_model::layout::Panel::ChannelRack);
                }
            }
        }
        Message::BoxSelect { from, to, additive } => {
            let (t0, t1) = (from.0.min(to.0), from.0.max(to.0));
            let (k0, k1) = (from.1.min(to.1), from.1.max(to.1));
            let hits: Vec<ClipId> = app
                .project
                .playlist
                .clips
                .iter()
                .filter(|c| (c.end() as f64) > t0 && (c.start as f64) < t1 && (k0..=k1).contains(&c.track))
                .map(|c| c.id)
                .collect();
            if !additive {
                app.playlist.selected.clear();
            }
            for hit in hits {
                if !app.playlist.selected.contains(&hit) {
                    app.playlist.selected.push(hit);
                }
            }
        }
        Message::Seek(tick) => {
            if let PlayMode::Pattern(_) = app.mode {
                app.mode = PlayMode::Song;
                app.refresh();
            }
            // Set the start marker; while playing, also jump there.
            app.song_start = timeline::marker_tick(tick, app.project.grid, app.project.signature) as f64;
            app.session.seek(app.song_start);
            app.position = app.song_start;
        }
        Message::Loop(range) => {
            app.checkpoint();
            let (grid, signature) = (app.project.grid, app.project.signature);
            app.project.playlist.loop_range = range.and_then(|(a, b)| {
                let (a, b) = (grid.snap(a.min(b).max(0.0) as Ticks, signature), grid.snap(a.max(b).max(0.0) as Ticks, signature));
                (b > a).then_some((a, b))
            });
            app.edited();
        }
        Message::Mute(track) => {
            // A drag down the dots is one undo step; the release ends it.
            app.begin_edit();
            if let Some(track) = app.project.playlist.tracks.get_mut(track) {
                track.mute = !track.mute;
            }
            app.edited();
        }
        Message::SelectTrack(track) => {
            app.playlist.selected_track = Some(track);
            app.playlist.selected.clear();
        }
        Message::MoveTrack { from, to } => {
            if from == to || from.max(to) >= app.project.playlist.tracks.len() { return; }
            app.checkpoint();
            let playlist = &mut app.project.playlist;
            let moved = playlist.tracks.remove(from);
            playlist.tracks.insert(to, moved);
            // Clips store row numbers. Shift only the rows crossed by the move.
            for clip in &mut playlist.clips {
                if clip.track == from {
                    clip.track = to;
                } else if (from..=to).contains(&clip.track) {
                    clip.track -= 1;
                } else if (to..=from).contains(&clip.track) {
                    clip.track += 1;
                }
            }
            app.playlist.selected_track = Some(to);
            app.edited();
        }
        Message::FitSong => {
            let width = app.panel_width(daw_model::layout::Panel::Playlist).unwrap_or(app.window.width);
            // Leave a bar of room after the end for adding to the song.
            let bar = app.project.signature.ticks_per_bar();
            let length = app.project.song_length().max(bar) + bar;
            app.playlist.time = TimeView::fit(length as f64, width - HEADER_WIDTH - canvas::BAR);
        }
        Message::AddTrack => {
            app.checkpoint();
            let index = app.playlist.selected_track.map(|t| t + 1).unwrap_or(app.project.playlist.tracks.len());
            let number = app.project.playlist.tracks.len() + 1;
            app.project.playlist.tracks.insert(index, daw_model::Track { name: format!("track {number}"), mute: false });
            for clip in &mut app.project.playlist.clips {
                if clip.track >= index {
                    clip.track += 1;
                }
            }
            app.playlist.selected_track = Some(index);
            app.edited();
        }
        Message::DeleteTrack => {
            app.playlist.selected.clear();
            delete_selected(app);
        }
        Message::Brush(source) => select_source(app, source),
        Message::Grid(grid) => app.project.grid = grid,
    }
}

/// Delete the selected clips, or the selected track when no clip is
/// selected. Returns false when nothing is selected.
pub fn delete_selected(app: &mut App) -> bool {
    if !app.playlist.selected.is_empty() {
        app.checkpoint();
        let selected = std::mem::take(&mut app.playlist.selected);
        app.project.playlist.clips.retain(|c| !selected.contains(&c.id));
        app.edited();
        return true;
    }
    let Some(track) = app.playlist.selected_track.filter(|&t| t < app.project.playlist.tracks.len()) else { return false };
    app.checkpoint();
    let name = app.project.playlist.tracks[track].name.clone();
    app.project.remove_track(track);
    let count = app.project.playlist.tracks.len();
    app.playlist.selected_track = Some(track.min(count - 1));
    app.playlist.top_track = app.playlist.top_track.min(count - 1);
    app.set_status(format!("deleted {name}"));
    app.edited();
    true
}

pub fn key(app: &mut App, key: &Key, modifiers: Modifiers) -> bool {
    match key {
        Key::Character(c) if modifiers.command() && c.as_str() == "u" => update(app, Message::MakeUnique),
        Key::Character(c) if modifiers == (Modifiers::COMMAND | Modifiers::SHIFT) && c.eq_ignore_ascii_case("c") => update(app, Message::Consolidate),
        Key::Character(c) if modifiers.is_empty() && c.as_str() == "m" => update(app, Message::MuteSelection),
        Key::Character(c) if modifiers.command() && c.as_str() == "a" => {
            app.playlist.selected = app.project.playlist.clips.iter().map(|c| c.id).collect();
        }
        Key::Character(c) if modifiers.command() && c.as_str() == "c" => {
            begin_drag(app);
            app.playlist.clipboard = std::mem::take(&mut app.playlist.originals);
        }
        Key::Character(c) if modifiers.command() && c.as_str() == "d" => update(app, Message::Duplicate),
        Key::Character(c) if modifiers.command() && c.as_str() == "v" => {
            let source = app.playlist.clipboard.clone();
            let Some(first) = source.iter().map(|c| c.start).min() else { return true };
            let offset = app.project.grid.snap_floor(app.position as Ticks, app.project.signature) as i64 - first as i64;
            paste(app, source, offset);
        }
        Key::Named(named @ (Named::ArrowLeft | Named::ArrowRight | Named::ArrowUp | Named::ArrowDown)) => {
            if app.playlist.selected.is_empty() {
                // With no clip selected, the arrows walk the tracks.
                let last = app.project.playlist.tracks.len().saturating_sub(1);
                let Some(track) = app.playlist.selected_track else { return false };
                match named {
                    Named::ArrowUp => app.playlist.selected_track = Some(track.saturating_sub(1)),
                    Named::ArrowDown => app.playlist.selected_track = Some((track + 1).min(last)),
                    _ => return false,
                }
                return true;
            }
            let step = app.project.grid.step(app.project.signature).unwrap_or(daw_model::STEP_TICKS) as f64;
            let (ticks, tracks) = match named {
                Named::ArrowLeft => (-step, 0),
                Named::ArrowRight => (step, 0),
                Named::ArrowUp => (0.0, -1),
                _ => (0.0, 1),
            };
            app.playlist.resizing = None;
            begin_drag(app);
            update(app, Message::Drag { ticks, tracks, bypass: false });
            update(app, Message::End);
        }
        _ => return false,
    }
    true
}

fn paste(app: &mut App, source: Vec<Clip>, offset: i64) {
    app.checkpoint();
    grow_tracks(app, source.iter().map(|c| c.track + 1).max().unwrap_or(0));
    let mut added = Vec::new();
    for clip in source {
        let id = app.project.add_clip(clip.track, (clip.start as i64 + offset).max(0) as Ticks, clip.source);
        if let Some(new) = app.project.playlist.clips.iter_mut().find(|c| c.id == id) {
            new.length = clip.length;
            new.offset = clip.offset;
            new.audio = clip.audio;
            new.muted = clip.muted;
        }
        added.push(id);
    }
    app.playlist.selected = added;
    app.edited();
}

pub fn source_picker(app: &App, key: &str, width: f32) -> El {
    let current = brush(app);
    let patterns = app.project.patterns.iter().map(|p| (ClipSource::Pattern(p.id), &p.name));
    let automation = app.project.automation.iter().map(|a| (ClipSource::Automation(a.id), &a.name));
    let audio = app.project.channels.iter().filter(|c| matches!(c.source, Source::Audio { .. }))
        .map(|c| (ClipSource::Audio(c.id), &c.name));
    let choices = patterns.chain(automation).chain(audio).map(|(source, name)| {
        let kind = match source {
            ClipSource::Pattern(_) => "Pattern",
            ClipSource::Automation(_) => "Automation",
            ClipSource::Audio(_) => "Audio",
        };
        let mut choice = Choice::new(name.clone(), Message::Brush(source), source == current);
        choice.detail = Some(kind.into());
        choice
    }).collect();
    super::help(
        widgets::select(key, Some(source_name(app, current)), "Clip", choices, width),
        "Choose a clip to place on a track. Double-click a placed clip to open it.",
    )
}

pub fn toolbar(app: &App) -> El {
    let mut items = vec![
        super::help(tool("Fit", Message::FitSong.into()), "Zoom to show the whole song"),
        super::help(tool("Make unique", Message::MakeUnique.into()), "Give the selected clips their own copy of their pattern"),
        tool("Consolidate", Message::Consolidate.into()),
        toggle("Stretch", app.playlist.stretch_mode, Message::StretchMode.into()),
        Btn::new("Track").icon(&icons::PLUS).help("Add a track").build(Message::AddTrack),
    ];
    if app.playlist.selected_track.is_some() {
        items.push(tool("Delete track", Message::DeleteTrack.into()));
    }
    items.push(super::action(app, "Import audio", Action::ImportAudio, None));
    items.push(super::labeled("Place clip", source_picker(app, "playlist-brush", 140.0)));
    items.push(Btn::new("Pattern").icon(&icons::PLUS).help("Create and select an empty pattern").build(AppMessage::NewPattern));
    items.push(super::labeled("Snap", pick_sized("playlist-snap", Grid::CHOICES.to_vec(), Some(app.project.grid), "Snap", 0.0, |g| Message::Grid(g).into())));
    super::bar(items)
}

/// Pitch, length, and direction for the selected audio clip.
fn audio_controls(app: &App, clip: &Clip) -> El {
    let semitones = app.playlist.pitch_edit.as_ref().filter(|(ids, _)| ids.contains(&clip.id))
        .map_or(clip.audio.semitones, |(_, pitch)| *pitch);
    let mut current = AudioText::new(clip);
    current.pitch = semitones.trunc().to_string();
    current.cents = format!("{:.3}", (semitones - semitones.trunc()) * 100.0);
    let draft = app.playlist.audio_text.as_ref().filter(|text| text.clip == clip.id).unwrap_or(&current);
    let pitch_field = widgets::field(app, "audio-pitch", &draft.pitch, "Pitch", |s| Message::AudioText(AudioField::Pitch, s).into(), Some(Message::AudioApply(AudioField::Pitch).into())).w(64.0);
    let cents_field = widgets::field(app, "audio-cents", &draft.cents, "Cents", |s| Message::AudioText(AudioField::Cents, s).into(), Some(Message::AudioApply(AudioField::Cents).into())).w(72.0);
    let ratio_field = widgets::field(app, "audio-stretch", &draft.stretch, "Ratio", |s| Message::AudioText(AudioField::Stretch, s).into(), Some(Message::AudioApply(AudioField::Stretch).into())).w(64.0);
    let range = (*AudioEdit::SEMITONES.start(), *AudioEdit::SEMITONES.end());
    let pitch = row().gap(8.0).center_y()
        .child(widgets::section("Audio clip"))
        .child(label("Pitch"))
        .child(Slider::new(semitones, range).bipolar().default(0.0).width(110.0).color(C.accent)
            .help("Drag to change pitch; double-click to reset")
            .build(|p| Message::AudioPitch((p * 100.0).round() / 100.0).into()))
        .child(pitch_field).child(label("semitones"))
        .child(cents_field).child(label("cents"))
        .child(Btn::new("Reset").ghost().help("Reset pitch and cents").build(Message::AudioReset(AudioField::Pitch)));
    let options = row().gap(8.0).center_y()
        .child(label("Length"))
        .child(pick_sized("audio-stretch-pick", vec![0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0], Some(clip.audio.stretch), "Ratio", 72.0, |s| Message::AudioStretch(s).into()))
        .child(ratio_field).child(label("×"))
        .child(Btn::new("Reset").ghost().help("Play at the original length").build(Message::AudioReset(AudioField::Stretch)))
        .child(widgets::divider())
        .child(toggle("Reverse", clip.audio.reverse, Message::Reverse.into()))
        .child(tool("Mute clips", Message::MuteSelection.into()));
    let controls = col().gap(6.0).px(12.0).py(8.0).child(pitch).child(options);
    col().w_full().fill(C.header).border_sides([1.0, 0.0, 0.0, 0.0], C.line)
        .child(super::scroll(controls, false, true).h(76.0))
}

pub fn view(app: &App) -> El {
    let canvas = canvas::view(app, "playlist", |app| Box::new(Arrangement { app, tempo: app.project.tempo_map() }))
        .on_drop_files(|app: &mut App, files, tx| {
            app.ui.drop = None;
            let at = tx.drop_point().map_or(Point::ORIGIN, |p| Point::new(p.x, p.y));
            let (start, track) = Arrangement { app, tempo: app.project.tempo_map() }.drop_at(at, ui::modifiers(tx.mods()));
            ui::send(app, tx, Message::Drop { paths: files.to_vec(), start, track }.into());
        })
        .accepts_extensions(crate::app::audio::EXTENSIONS)
        .on_drop_move(|app: &mut App, p, _| app.ui.drop = Some(("playlist", Point::new(p.x, p.y))))
        .on_drop_hover(|app: &mut App, over, _| if !over { app.ui.drop = None; });
    let mut editor = col().w_full().h_full().child(col().w_full().grow(1.0).min_h(0.0).child(canvas));
    if app.project.playlist.clips.is_empty() && app.ui.drop.is_none() && !matches!(app.ui.pointer, Some(("playlist", _))) {
        let brush = brush(app);
        let lines = vec![
            format!("Click a track to place {}.", source_name(app, brush)),
            "Drop WAV files on a track to place them there.".to_string(),
            "Drag along the bar numbers to set a loop.".to_string(),
        ];
        let hint = super::empty_state("Empty song", &lines, Vec::new());
        return editor.child(hint.absolute(0.0, 0.0).w_full().h_full().inert());
    }
    let selected = app.project.playlist.clips.iter().find(|c| app.playlist.selected.contains(&c.id) && matches!(c.source, ClipSource::Audio(_)));
    if let Some(clip) = selected { editor = editor.child(audio_controls(app, clip)); }
    editor
}

#[cfg(test)]
mod tests {
    use super::loop_tick;

    #[test]
    fn loop_tick_keeps_clip_edges() {
        assert_eq!(loop_tick(-1e-9, 100.0), 0.0);
        assert_eq!(loop_tick(100.0, 100.0), 100.0);
        assert_eq!(loop_tick(150.0, 100.0), 50.0);
        assert_eq!(loop_tick(200.0, 100.0), 100.0);
    }
}
