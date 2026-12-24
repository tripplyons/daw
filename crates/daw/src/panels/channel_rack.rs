//! Channels of the selected pattern with FL-style step buttons.
//!
//! Dragging across the steps draws or erases them, over several channels if
//! the pointer goes there. Channels reorder by dragging their names, and a
//! channel dropped on a mixer insert plays through it. WAV files dropped on
//! the rack become samplers. The steps scroll sideways on their own, so each
//! channel's name, volume, and insert stay in view.

use std::path::PathBuf;

use daw_engine::song::channel_node;
use daw_model::{ChannelId, InsertId, STEP_TICKS, Source, SynthParams, Target};
use rune::{Color, Cursor, Drag as Gesture, El, Phase, Tx, col, el, row};

use super::browser::{self, DropZone};
use super::{carry, label};
use crate::app::{App, Message as AppMessage};
use crate::input::{Key, key::Named};
use crate::menu;
use crate::task::Task;
use crate::theme::{self, C};
use crate::ui::{self, widgets::{self, Btn, Choice, Slider}};

const MAX_STEPS: u64 = 64;
/// How long the channel menu's preview holds its note.
const PREVIEW_LENGTH: std::time::Duration = std::time::Duration::from_millis(400);

#[derive(Debug, Clone)]
pub enum Message {
    /// Select a channel for the piano roll and the parameter panel.
    Select(ChannelId),
    /// Select a channel and show or hide its plugin window, if it has one.
    Open(ChannelId),
    /// Turn the steps between two on or off; a drag is one undo step.
    Steps { id: ChannelId, from: u64, to: u64, on: bool },
    Mute(ChannelId),
    /// Set a channel's color, 0xRRGGBB.
    Color(ChannelId, u32),
    Volume(ChannelId, f32),
    Route(ChannelId, InsertId),
    Remove,
    AddSynth,
    AddSampler,
    SamplePicked(Option<PathBuf>),
    Preview(ChannelId),
    /// WAV files dropped on the rack, one sampler each.
    Drop(Vec<PathBuf>),
}

/// The drag across the steps: what it draws, and where it was last.
#[derive(Debug, Clone, Copy)]
pub struct Painting {
    on: bool,
    /// The row it began in.
    first: usize,
    row: usize,
    step: u64,
}

impl From<Message> for AppMessage {
    fn from(message: Message) -> Self {
        AppMessage::Rack(message)
    }
}

pub fn select(app: &mut App, id: ChannelId) {
    if app.selected_channel != Some(id) {
        app.selected_channel = Some(id);
        super::piano_roll::target_changed(app);
    }
    if let Some(channel) = app.project.channel(id) {
        app.selected_insert = channel.insert;
        app.param_instance = match channel.source {
            Source::Plugin(instance) => Some(instance),
            _ => None,
        };
    }
    app.midi_target();
}

/// Delete the selected channel with its notes, plugin, and automation.
pub fn delete_selected(app: &mut App) -> bool {
    let Some(id) = app.selected_channel.filter(|&c| app.project.channel(c).is_some()) else { return false };
    app.checkpoint();
    let name = app.project.channel(id).map(|c| c.name.clone()).unwrap_or_default();
    let index = app.project.channels.iter().position(|c| c.id == id).unwrap_or(0);
    app.project.remove_channel(id);
    let next = app.project.channels.get(index).or(app.project.channels.last()).map(|c| c.id);
    if app.playlist.brush == Some(daw_model::ClipSource::Audio(id)) { app.playlist.brush = None; }
    if let Some(next) = next {
        select(app, next);
    } else {
        app.selected_channel = None;
        super::piano_roll::target_changed(app);
    }
    app.set_status(format!("deleted {name}"));
    app.edited();
    true
}

pub fn update(app: &mut App, message: Message) -> Task {
    match message {
        Message::Select(id) => select(app, id),
        Message::Open(id) => {
            select(app, id);
            match app.project.channel(id).map(|c| &c.source) {
                Some(Source::Plugin(instance)) => return Task::done(AppMessage::TogglePlugin(*instance)),
                Some(Source::Synth(_)) => return menu::update(app, menu::Message::Open(menu::Item::Synth(id))),
                Some(Source::Sampler { .. }) => return update(app, Message::Preview(id)),
                // An audio channel is its clips.
                Some(Source::Audio { .. }) => {
                    app.playlist.selected = app.project.playlist.clips.iter().filter(|c| c.source == daw_model::ClipSource::Audio(id)).map(|c| c.id).collect();
                    app.show_panel(daw_model::layout::Panel::Playlist);
                }
                None => {}
            }
        }
        Message::Steps { id, from, to, on } => {
            let Some(pattern) = app.project.pattern(app.selected_pattern) else { return Task::none() };
            let changed: Vec<u64> = (from.min(to)..=from.max(to)).filter(|&s| pattern.step_on(id, s) != on).collect();
            if changed.is_empty() { return Task::none(); }
            app.begin_edit();
            // The roll's selection is by position, which these change.
            if app.selected_channel == Some(id) { app.piano_roll.selected.clear(); }
            if let Some(pattern) = app.project.pattern_mut(app.selected_pattern) {
                for step in changed { pattern.toggle_step(id, step); }
            }
            app.edited();
        }
        Message::Mute(id) => {
            app.checkpoint();
            if let Some(channel) = app.project.channel_mut(id) {
                channel.mute = !channel.mute;
            }
            app.edited();
        }
        Message::Color(id, color) => {
            app.checkpoint();
            if let Some(channel) = app.project.channel_mut(id) {
                channel.color = Some(color);
            }
            app.edited();
        }
        Message::Volume(id, volume) => {
            if app.project.channel(id).is_none_or(|c| c.volume == volume) { return Task::none(); }
            app.begin_edit();
            if let Some(channel) = app.project.channel_mut(id) {
                channel.volume = volume;
            }
            app.session.set_mix(&app.project, Target::ChannelVolume(id), volume);
            app.mark_edited();
            app.touched(Target::ChannelVolume(id), volume);
        }
        Message::Route(id, insert) => {
            app.checkpoint();
            if let Some(channel) = app.project.channel_mut(id) {
                channel.insert = insert;
            }
            app.selected_insert = insert;
            app.edited();
        }
        Message::Remove => {
            delete_selected(app);
        }
        Message::AddSynth => {
            app.checkpoint();
            let number = app.project.channels.len() + 1;
            let id = app.project.add_channel(&format!("synth {number}"), Source::Synth(SynthParams::default()));
            select(app, id);
            app.edited();
        }
        Message::AddSampler => {
            return Task::open("WAV audio", &["wav", "wave"], None, |path| Message::SamplePicked(path).into());
        }
        Message::SamplePicked(Some(path)) => return update(app, Message::Drop(vec![path])),
        Message::Drop(paths) => {
            app.checkpoint();
            for path in paths {
                let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "sample".into());
                let source = Source::Sampler { path: path.to_string_lossy().into_owned(), root_key: daw_model::DEFAULT_KEY };
                let id = app.project.add_channel(&name, source);
                select(app, id);
            }
            app.edited();
        }
        Message::SamplePicked(None) => {}
        Message::Preview(id) => {
            if let Some(channel) = app.project.channel(id) {
                let node = channel_node(&channel.source, id);
                app.session.preview_note(node, daw_model::DEFAULT_KEY, 0.8, PREVIEW_LENGTH);
            }
            select(app, id);
        }
    }
    Task::none()
}

pub fn toolbar(_app: &App) -> El {
    super::bar(vec![
        Btn::new("Synth").icon(&crate::ui::icons::PLUS).help("Add a built-in synth channel").build(Message::AddSynth),
        Btn::new("Sample").icon(&crate::ui::icons::PLUS).help("Load a WAV file into a sampler channel").build(Message::AddSampler),
        Btn::new("Delete").help("Delete the selected channel").build(Message::Remove),
    ])
}

/// Up and down select the channel beside this one.
pub fn key(app: &mut App, key: &Key) -> bool {
    let step = match key {
        Key::Named(Named::ArrowUp) => -1,
        Key::Named(Named::ArrowDown) => 1,
        _ => return false,
    };
    let channels = &app.project.channels;
    let Some(at) = channels.iter().position(|c| Some(c.id) == app.selected_channel) else { return false };
    let id = channels[at.saturating_add_signed(step).min(channels.len() - 1)].id;
    select(app, id);
    true
}

const ROW: f32 = 32.0;
const ROW_GAP: f32 = 4.0;
const PAD: f32 = 16.0;
const PAD_GAP: f32 = 3.0;
/// The width of a beat's four pads, and of that with the space after it.
const BEAT: f32 = 4.0 * (PAD + PAD_GAP) + 4.0;

/// Where a step's pad begins in its row.
fn pad_x(step: u64) -> f32 {
    (step / 4) as f32 * BEAT + (step % 4) as f32 * (PAD + PAD_GAP)
}

/// The step at a place in the row; gaps belong to the pad before them.
fn step_at(x: f32, steps: u64) -> u64 {
    let x = x.max(0.0);
    let beat = (x / BEAT) as u64;
    let within = ((x - beat as f32 * BEAT) / (PAD + PAD_GAP)) as u64;
    (beat * 4 + within.min(3)).min(steps - 1)
}

/// Draw or erase steps while the pointer moves over the rows.
fn paint(app: &mut App, d: &Gesture, tx: &mut Tx, row: usize, steps: u64) {
    if d.phase == Phase::Up {
        app.ui.painting = None;
        ui::send(app, tx, if d.cancelled() { AppMessage::CancelEdit } else { AppMessage::MouseReleased });
        return;
    }
    let step = step_at(d.x, steps);
    let channel = |app: &App, row: usize| app.project.channels.get(row).filter(|c| !matches!(c.source, Source::Audio { .. })).map(|c| c.id);
    if d.phase == Phase::Down {
        ui::touch(app);
        let Some(id) = channel(app, row) else { return };
        ui::send(app, tx, Message::Select(id).into());
        let on = !app.project.pattern(app.selected_pattern).is_some_and(|p| p.step_on(id, step));
        app.ui.painting = Some(Painting { on, first: row, row, step });
        ui::send(app, tx, Message::Steps { id, from: step, to: step, on }.into());
        return;
    }
    let Some(last) = app.ui.painting else { return };
    // A drag along one row keeps to it unless it clearly leaves.
    let rows = (d.y / (ROW + ROW_GAP)).floor() as isize;
    let row = last.first.saturating_add_signed(rows).min(app.project.channels.len().saturating_sub(1));
    if (row, step) == (last.row, last.step) { return; }
    app.ui.painting = Some(Painting { row, step, ..last });
    let Some(id) = channel(app, row) else { return };
    // Fill in what a quick drag jumped over.
    let from = if row == last.row { last.step } else { step };
    ui::send(app, tx, Message::Steps { id, from, to: step, on: last.on }.into());
}

/// One step pad: lit in the channel's color when on.
fn step_pad(on: bool, shade: bool, lit: Color) -> El {
    let fill = match (on, shade) {
        (true, _) => lit,
        (false, true) => theme::RAISED_HOVER,
        (false, false) => theme::RAISED,
    };
    let pad = el().size(PAD, 24.0).radius(4.0).fill(fill);
    if on { pad.hover(Color::WHITE.alpha(0.12)) } else { pad.hover(C.hover) }
}

/// Where a channel plays, in as little room as there is.
fn route_name(app: &App, insert: InsertId, short: bool) -> String {
    if !short { return app.project.insert_label(insert); }
    match app.project.mixer.inserts.iter().position(|i| i.id == insert) {
        Some(0) | None => "M".into(),
        Some(n) => n.to_string(),
    }
}

/// Taking WAV files dropped anywhere on the rack.
fn drops(content: El) -> El {
    content
        .on_drop_files(|app: &mut App, files, tx| {
            app.ui.drop = None;
            ui::send(app, tx, Message::Drop(files.to_vec()).into());
        })
        .accepts_extensions(crate::app::audio::EXTENSIONS)
        .on_drop_hover(|app: &mut App, over, _| app.ui.drop = over.then_some(("rack", crate::input::Point::ORIGIN)))
}

pub fn view(app: &App) -> El {
    let Some(pattern) = app.project.pattern(app.selected_pattern) else { return label("No pattern") };
    let steps = (pattern.length / STEP_TICKS).clamp(1, MAX_STEPS);
    if app.project.channels.is_empty() {
        return browser::zone(app, DropZone::Rack, drops(widgets::empty_state(
            "No channels yet",
            &["Add a synth or a sample, or drag an instrument here from the browser.".to_string()],
            vec![
                Btn::new("Synth").icon(&crate::ui::icons::PLUS).build(Message::AddSynth),
                Btn::new("Sample").icon(&crate::ui::icons::PLUS).build(Message::AddSampler),
            ],
        ).w_full().h_full()));
    }
    // A narrow rack gives its room to the steps.
    let width = app.panel_width(daw_model::layout::Panel::ChannelRack).unwrap_or(700.0);
    let short = width < 700.0;
    let (name_width, volume_width, route_width) = if short { (88.0, 44.0, 42.0) } else { (118.0, 74.0, 100.0) };
    let mut heads = col().gap(ROW_GAP).pl(8.0).py(10.0);
    let mut lines = col().gap(ROW_GAP).pr(10.0).py(10.0);
    for (index, channel) in app.project.channels.iter().enumerate() {
        let id = channel.id;
        let selected = app.selected_channel == Some(id);
        let color = theme::rgb(app.project.channel_color(id));
        // Lit like an effect button while the plugin window is showing.
        let open = matches!(channel.source, Source::Plugin(instance) if app.session.editor_open(instance));
        let muted = channel.mute;
        let stripe = el().size(4.0, 24.0).radius(2.0).fill(if muted { theme::mix(theme::SURFACE, color, 0.35) } else { color });
        let mute = Btn::new("M").width(24.0).look(if muted { widgets::Look::On } else { widgets::Look::Ghost })
            .help(if muted { "Unmute channel" } else { "Mute channel" })
            .build(Message::Mute(id));
        let opens = match channel.source {
            Source::Plugin(_) => "show or hide its plugin",
            Source::Synth(_) => "change its sound",
            Source::Sampler { .. } => "hear it",
            Source::Audio { .. } => "find its clips",
        };
        let name = Btn::new(channel.name.clone()).width(name_width).start()
            .look(if open { widgets::Look::On } else if selected { widgets::Look::Selected } else { widgets::Look::Ghost })
            .help(format!("{}\nClick to select; double-click to {opens}.\nDrag to reorder, or onto a mixer insert to play through it.\nRight-click to rename, color, or delete", channel.name))
            .key(format!("channel-{}", id.0))
            .view()
            .on_double_press_tx(ui::on(Message::Open(id)))
            .on_secondary_press(move |app: &mut App, _, tx: &mut Tx| ui::send(app, tx, menu::Message::Open(menu::Item::Channel(id)).into()));
        let name = carry::source(app, carry::Item::Channel(id), Some(Message::Select(id).into()), name);
        let volume = Slider::new(channel.volume, (0.0, 1.0)).default(0.8).width(volume_width).color(color)
            .help(format!("Channel volume: {:.0}%\nDouble-click for 80%; right-click to automate", channel.volume * 100.0))
            .on_secondary(AppMessage::Automate(Target::ChannelVolume(id)))
            .build(move |v| Message::Volume(id, v).into());
        let choices = app.project.mixer.inserts.iter()
            .map(|i| Choice::new(app.project.insert_label(i.id), Message::Route(id, i.id), i.id == channel.insert))
            .collect();
        let route = widgets::select_with(&format!("route-{}", id.0), Some(route_name(app, channel.insert, short)), "Insert", choices, route_width,
            Some(format!("Plays through mixer insert {}", app.project.insert_label(channel.insert))));
        let mut head = row().gap(6.0).center_y().h(ROW).pl(6.0).pr(8.0).radius(theme::RADIUS)
            .child(stripe).child(mute).child(name).child(volume).child(route);
        // Audio channels play from playlist clips, not steps.
        let mut line = if matches!(channel.source, Source::Audio { .. }) {
            row().h(ROW).px(4.0).center_y().child(label("Plays from audio clips in the playlist"))
        } else {
            let mut pads = el().size(pad_x(steps - 1) + PAD, ROW).cursor(Cursor::Pointer);
            for step in 0..steps {
                let shade = (step / 4) % 2 == 1;
                pads = pads.child(step_pad(pattern.step_on(id, step), shade, color).absolute(pad_x(step), (ROW - 24.0) / 2.0));
            }
            pads.on_drag(move |app: &mut App, d: &mut Gesture, tx: &mut Tx| paint(app, d, tx, index, steps))
        };
        if selected {
            head = head.fill(C.well);
            line = line.fill(C.well);
        }
        heads = heads.child(browser::zone(app, DropZone::Channel(id), head));
        lines = lines.child(browser::zone_part(app, DropZone::Channel(id), "steps", line));
    }
    let steps = col().grow(1.0).min_w(0.0).child(lines).scroll_x().scroll_edge_fade(16.0);
    let rack = super::scroll(row().w_full().child(heads).child(steps), true, false);
    let rack = drops(col().w_full().h_full().child(rack));
    let rack = if matches!(app.ui.drop, Some(("rack", _))) { rack.outline(1.5, -1.5, C.accent) } else { rack };
    browser::zone(app, DropZone::Rack, rack)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pad_is_where_its_step_is_painted() {
        for step in 0..32 {
            assert_eq!(step_at(pad_x(step), 32), step);
            assert_eq!(step_at(pad_x(step) + PAD - 0.5, 32), step);
        }
        assert_eq!(step_at(-20.0, 32), 0);
        assert_eq!(step_at(9999.0, 32), 31);
    }
}
