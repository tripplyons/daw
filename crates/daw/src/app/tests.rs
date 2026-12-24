//! Drives `App::update` the way the UI does and checks the project.

mod computer_keyboard;
mod gestures;
mod scan_tasks;

use daw_engine::output::BitDepth;
use daw_model::automation::{Shape, TimeSnap, ValueSnap};
use daw_model::layout::{Axis, Panel};
use daw_model::time::Grid;
use daw_model::{ClipSource, Target};
use crate::input::key::{Code, Physical};
use crate::input::{self as keyboard, Key, Location, Modifiers};

use super::*;
use crate::panels::{automation as auto, piano_roll as roll, playlist as list, timeline};

/// A fresh app that ignores the user's config and writes its own to a temp file.
fn app() -> App {
    let mut app = App::boot().0;
    app.keymap = crate::keys::Keymap::default();
    app.config.ui_scale = 100;
    app.config_error = None;
    let id = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("daw-app-config-{}-{:p}", std::process::id(), &id));
    app.config_path = dir.join("config.json");
    app
}

#[test]
fn switching_patterns_from_either_grid_updates_the_roll_transport_and_next_clip() {
    let mut app = app();
    let first = app.selected_pattern;
    let second = app.project.add_pattern();
    let channel = app.project.add_channel("Lead", daw_model::Source::Synth(Default::default()));
    app.project.pattern_mut(second).unwrap().notes_mut(channel).push(daw_model::Note {
        start: 0, key: 60, length: 240, velocity: 0.8,
    });
    app.mode = PlayMode::Pattern(first);
    let _ = app.update(list::Message::Brush(ClipSource::Pattern(second)).into());
    assert_eq!(app.selected_channel, Some(channel));
    assert_eq!(app.selected_pattern, second);
    assert_eq!(app.mode, PlayMode::Pattern(second));
    assert!(app.undo.is_empty());
    let _ = app.update(list::Message::Add { start: 0, track: 1 }.into());
    let _ = app.update(list::Message::End.into());
    let clip = &app.project.playlist.clips[0];
    assert_eq!(clip.source, ClipSource::Pattern(second));
    let id = clip.id;
    let _ = app.update(Message::SelectPattern(first));
    assert_eq!(app.playlist.brush, Some(ClipSource::Pattern(first)));
    let _ = app.update(list::Message::Begin { id, edge: None, pick: timeline::Pick::Replace }.into());
    assert_eq!(app.selected_pattern, second);
    assert_eq!(app.mode, PlayMode::Pattern(second));
    assert_eq!(app.undo.len(), 1);
}

#[test]
fn clip_menu_selects_without_editing_and_duplicates_as_one_undo_step() {
    use crate::menu::{Item, Message as Menu};
    let mut app = app();
    let pattern = app.selected_pattern;
    let a = app.project.add_clip(0, 0, ClipSource::Pattern(pattern));
    let b = app.project.add_clip(1, 3840, ClipSource::Pattern(pattern));
    let other = app.project.add_clip(2, 0, ClipSource::Pattern(pattern));
    let original = app.project.playlist.clips.iter_mut().find(|c| c.id == a).unwrap();
    original.offset = 120;
    original.length = 1440;
    original.muted = true;
    original.audio = daw_model::AudioEdit { stretch: 1.5, semitones: 3.0, reverse: true };
    let before = app.project.playlist.clips.clone();
    app.playlist.selected = vec![a, b];
    let _ = app.update(Menu::Open(Item::Clip(a)).into());
    assert_eq!(app.playlist.selected, vec![a, b]);
    assert_eq!(app.project.playlist.clips, before);
    assert!(app.undo.is_empty());
    assert!(!app.dirty);
    let _ = app.update(Menu::Choose(Box::new(list::Message::Duplicate.into())).into());
    assert!(app.menu.is_none());
    assert_eq!(app.project.playlist.clips.len(), 5);
    assert_eq!(app.undo.len(), 1);
    let copy = &app.project.playlist.clips[3];
    assert_eq!(copy.start, 7680);
    assert_eq!((copy.length, copy.offset, copy.muted, copy.audio), (before[0].length, before[0].offset, before[0].muted, before[0].audio));
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.playlist.clips, before);

    let _ = app.update(Menu::Open(Item::Clip(other)).into());
    assert_eq!(app.playlist.selected, vec![other]);
    let _ = app.update(Menu::Choose(Box::new(list::Message::DeleteSelection.into())).into());
    assert_eq!(app.project.playlist.clips.iter().map(|c| c.id).collect::<Vec<_>>(), vec![a, b]);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.playlist.clips, before);
}

#[test]
fn tile_header_actions_target_the_named_tile_and_close_stale_menus() {
    use crate::menu::{Item, Message as Menu};
    let mut app = app();
    let target = app.layout().find_panel(Panel::PianoRoll).unwrap();
    let _ = app.update(Message::TileAction(target, Action::Zoom));
    assert_eq!(app.layout().focused, target);
    assert!(app.layout().zoomed);
    let _ = app.update(Message::TileAction(target, Action::Zoom));
    let count = app.layout().leaves().len();
    let _ = app.update(Message::SplitTile(target, Axis::Vertical));
    assert_eq!(app.layout().leaves().len(), count + 1);
    let tile = app.layout().focused;
    let _ = app.update(Menu::Open(Item::Tools(tile)).into());
    let _ = app.update(Message::Action(Action::Close));
    assert!(app.menu.is_none());
    assert!(!app.layout().leaves().contains(&tile));
    let _ = app.update(Message::TileAction(tile, Action::Zoom));
    assert!(!app.layout().zoomed, "stale tile messages do nothing");
}

#[test]
fn split_handles_follow_the_cursor_and_gaps_do_not_focus_a_neighbor() {
    let mut app = app();
    app.window = Size::new(1000.0, 664.0);
    *app.layout_mut() = daw_model::layout::Layout::single(Panel::Playlist);
    let upper = app.layout_mut().split(Axis::Horizontal, Panel::Automation);
    let lower = app.layout_mut().split(Axis::Vertical, Panel::ChannelRack);
    let _ = app.update(Message::MouseMoved(Point::new(502.0, 100.0)));
    let _ = app.update(Message::MousePressed);
    assert_eq!(app.layout().focused, lower, "a split handle does not change focus");
    let _ = app.update(Message::MouseMoved(Point::new(505.0, 100.0)));
    let _ = app.update(Message::MousePressed);
    assert_eq!(app.layout().focused, upper);

    let _ = app.update(Message::SplitDrag(vec![]));
    let _ = app.update(Message::MouseMoved(Point::new(600.0, 200.0)));
    let first = app.layout().rects_with_gap(app.tile_area(), view::GUTTER)[0].1;
    assert!((first.x + first.width + view::GUTTER / 2.0 - 600.0).abs() < 1.0);
    let _ = app.update(Message::SplitDrag(vec![true]));
    let _ = app.update(Message::MouseMoved(Point::new(800.0, 400.0)));
    let upper = app.layout().rects_with_gap(app.tile_area(), view::GUTTER).into_iter().find(|(id, _)| *id == upper).unwrap().1;
    assert!((upper.y + upper.height + view::GUTTER / 2.0 - 400.0).abs() < 1.0);
    let _ = app.update(Message::MouseReleased);
    assert!(app.dragging_split.is_none());
}

#[test]
fn ui_scale_updates_geometry_and_persists_without_editing_the_project() {
    let mut app = app();
    app.window = Size::new(1400.0, 860.0);
    app.cursor = Point::new(700.0, 400.0);
    let _ = app.update(settings::Message::UiScale(125).into());
    assert_eq!(app.window, Size::new(1120.0, 688.0));
    assert_eq!(app.cursor, Point::new(560.0, 320.0));
    assert_eq!(crate::config::load(&app.config_path).0.ui_scale, 125);
    assert!(!app.dirty);
    assert!(app.undo.is_empty());
    let _ = app.update(settings::Message::UiScale(0).into());
    assert_eq!(app.config.ui_scale, 125);
    let _ = app.update(settings::Message::UiScale(100).into());
    assert_eq!(app.window, Size::new(1400.0, 860.0));
    std::fs::remove_dir_all(app.config_path.parent().unwrap()).unwrap();
}

#[test]
fn clip_context_menu_supports_keyboard_selection_and_activation() {
    let mut app = app();
    focus(&mut app, Panel::Playlist);
    let id = app.project.add_clip(0, 0, ClipSource::Pattern(app.selected_pattern));
    app.playlist.selected = vec![id];
    let _ = app.update(Message::Action(Action::ContextMenu));
    assert!(matches!(app.menu.as_ref().map(|m| m.item), Some(menu::Item::Clip(clicked)) if clicked == id));
    let _ = app.update(menu::Message::Move(1).into()); // open
    let _ = app.update(menu::Message::Move(1).into()); // duplicate
    let _ = app.update(menu::Message::Activate.into());
    assert_eq!(app.project.playlist.clips.len(), 2);
    assert!(app.menu.is_none());
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.playlist.clips.len(), 1);
}

fn wait_saves(app: &mut App) -> usize {
    let mut count = 0;
    while let Some(finished) = app.saving.wait() { let _ = app.save_finished(finished); count += 1; }
    count
}

fn wait_audio(app: &mut App) {
    app.session.wait_preparation(&mut app.project, app.mode).unwrap();
}

fn wait_renders(app: &mut App) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while app.rendering.busy() {
        app.poll_renders();
        assert!(std::time::Instant::now() < deadline, "audio render timed out");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// A plugin's value, and whether it has a sidechain input.
struct TestPlugin(f32, bool);

impl daw_plugins::Controller for TestPlugin {
    fn params(&self) -> Vec<daw_plugins::ParamInfo> {
        vec![daw_plugins::ParamInfo { id: 0, name: "value".into(), units: String::new(), steps: 0, default: 0.0, automatable: true }]
    }
    fn param_value(&self, _: u32) -> f32 { self.0 }
    fn set_param(&mut self, _: u32, value: f32) { self.0 = value; }
    fn param_text(&self, _: u32, value: f32) -> String { value.to_string() }
    fn save_state(&self) -> Result<Vec<u8>, daw_plugins::PluginError> { Ok(self.0.to_le_bytes().to_vec()) }
    fn restore_state(&mut self, state: &[u8]) -> Result<(), daw_plugins::PluginError> {
        self.0 = f32::from_le_bytes(state.try_into().map_err(|_| daw_plugins::PluginError::Load("invalid test state".into()))?);
        Ok(())
    }
    fn has_editor(&self) -> bool { false }
    fn has_sidechain_input(&self) -> bool { self.1 }
    fn open_editor(&mut self, _: &str) -> Result<(), daw_plugins::PluginError> { Err(daw_plugins::PluginError::Load("no editor".into())) }
    fn hide_editor(&mut self) {}
    fn editor_open(&self) -> bool { false }
    fn take_touches(&mut self) -> Vec<daw_plugins::Touch> { Vec::new() }
}

fn press(code: Code, key: Key, modifiers: Modifiers) -> Message {
    Message::Key(
        keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Code(code),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        },
        false,
    )
}

fn focus(app: &mut App, panel: Panel) {
    let layout = app.layout_mut();
    let tile = layout.focused;
    layout.set_panel(tile, panel);
}

fn char_key(c: &str) -> Key {
    Key::Character(c.into())
}

fn points(app: &App) -> Vec<(u64, f32, Shape)> {
    let id = app.automation.clip.expect("clip open");
    app.project.automation_clip(id).unwrap().envelope.points.iter().map(|p| (p.time, p.value, p.shape)).collect()
}

#[test]
fn bind_mode_creates_clip_on_first_touch_only() {
    let mut app = app();
    let _ = app.update(Message::Action(Action::ToggleBind));
    let channel = app.project.channels[0].id;
    app.touched(Target::ChannelVolume(channel), 0.6);
    app.touched(Target::ChannelVolume(channel), 0.7);
    assert_eq!(app.project.automation.len(), 1);
    let clip = &app.project.automation[0];
    assert_eq!(clip.target, Target::ChannelVolume(channel));
    assert!((clip.envelope.points[0].value - 0.6).abs() < 1e-6);
    assert!(app.project.playlist.clips.iter().any(|c| c.source == ClipSource::Automation(clip.id)));
    assert_eq!(app.automation.clip, Some(clip.id));
    assert!(app.layout().find_panel(Panel::Automation).is_some());
    assert_eq!(app.last_touched.front().map(|t| t.0), Some(Target::ChannelVolume(channel)));
}

#[test]
fn automation_points_snap_to_time_and_value_and_undo() {
    let mut app = app();
    let _ = app.update(Message::Automate(Target::Tempo));
    app.automation.time_snap = TimeSnap::Grid(Grid::Division(16));
    app.automation.value_snap = ValueSnap::Step(0.05);
    let before = points(&app);

    let _ = app.update(auto::Message::Add { time: 1000.0, value: 0.52, bypass: false }.into());
    let _ = app.update(auto::Message::End.into());
    assert!(points(&app).contains(&(960, 0.5, Shape::Linear)), "{:?}", points(&app));
    let index = points(&app).iter().position(|p| p.0 == 960).unwrap();

    // Drag right by a bit more than a sixteenth; the point lands on the grid.
    let _ = app.update(auto::Message::Begin { index, additive: false }.into());
    let _ = app.update(auto::Message::Drag { ticks: 250.0, value: 0.0, bypass: false }.into());
    let _ = app.update(auto::Message::End.into());
    assert!(points(&app).iter().any(|p| p.0 == 1200 && (p.1 - 0.5).abs() < 1e-6), "{:?}", points(&app));

    // Cmd (Ctrl on Linux) bypasses snapping.
    let index = points(&app).iter().position(|p| p.0 == 1200).unwrap();
    let _ = app.update(auto::Message::Begin { index, additive: false }.into());
    let _ = app.update(auto::Message::Drag { ticks: 7.0, value: 0.013, bypass: true }.into());
    let _ = app.update(auto::Message::End.into());
    assert!(points(&app).iter().any(|p| p.0 == 1207 && (p.1 - 0.513).abs() < 1e-4), "{:?}", points(&app));

    for _ in 0..3 {
        let _ = app.update(Message::Action(Action::Undo));
    }
    assert_eq!(points(&app), before);
    let _ = app.update(Message::Action(Action::Redo));
    assert!(points(&app).contains(&(960, 0.5, Shape::Linear)));
}

#[test]
fn automation_shapes_tension_keys_and_delete() {
    let mut app = app();
    let _ = app.update(Message::Automate(Target::Tempo));
    let _ = app.update(auto::Message::CycleShape(0).into());
    assert_eq!(points(&app)[0].2, Shape::Curve);
    let _ = app.update(auto::Message::BeginTension(0).into());
    let _ = app.update(auto::Message::Tension(0, 3.0).into());
    let id = app.automation.clip.unwrap();
    assert_eq!(app.project.automation_clip(id).unwrap().envelope.points[0].tension, 1.0);

    focus(&mut app, Panel::Automation);
    let _ = app.update(press(Code::KeyA, char_key("a"), Modifiers::COMMAND));
    assert_eq!(app.automation.selected.len(), 2);
    let _ = app.update(press(Code::Digit5, char_key("5"), Modifiers::empty()));
    assert!(points(&app).iter().all(|p| p.2 == Shape::Stairs(4)));

    // Duplicate the selection after itself.
    let _ = app.update(press(Code::KeyD, char_key("d"), Modifiers::COMMAND));
    assert_eq!(points(&app).len(), 4);

    let _ = app.update(press(Code::Delete, Key::Named(keyboard::key::Named::Delete), Modifiers::empty()));
    assert_eq!(points(&app).len(), 2);
}

#[test]
fn box_select_line_and_lfo_replace_ranges() {
    let mut app = app();
    let _ = app.update(Message::Automate(Target::Tempo));
    let length = app.project.automation_clip(app.automation.clip.unwrap()).unwrap().length;

    let line = vec![
        daw_model::automation::Point::new(960, 0.0),
        daw_model::automation::Point::new(1920, 1.0),
    ];
    let _ = app.update(auto::Message::Replace { start: 960, end: 1920, points: line }.into());
    assert_eq!(points(&app).len(), 4);

    let _ = app.update(auto::Message::BoxSelect { t0: 900.0, t1: 2000.0, v0: 0.0, v1: 1.0, additive: false }.into());
    assert_eq!(app.automation.selected.len(), 2);

    app.automation.lfo_rate = auto::LfoRate(4);
    let _ = app.update(auto::Message::Lfo.into());
    let pts = points(&app);
    assert!(pts.len() > 4, "{pts:?}");
    assert!(pts.iter().all(|p| p.1 >= -1e-6 && p.1 <= 1.0 + 1e-6));
    assert!(pts.windows(2).all(|w| w[0].0 <= w[1].0));
    assert_eq!(pts.last().unwrap().0, length);
}

#[test]
fn recording_overwrites_between_touches() {
    let mut app = app();
    let target = Target::Tempo;
    app.record = true;
    app.playing = true;
    app.position = 0.0;
    app.touched(target, 0.2);
    let id = app.project.automation_for(target).unwrap();
    for (position, value) in [(480.0, 0.4), (960.0, 0.6), (1440.0, 0.8)] {
        app.position = position;
        app.touched(target, value);
    }
    let pts: Vec<(u64, f32)> = app.project.automation_clip(id).unwrap().envelope.points.iter().map(|p| (p.time, p.value)).collect();
    assert!(pts.contains(&(480, 0.4)) && pts.contains(&(1440, 0.8)), "{pts:?}");

    // Second pass over the same range replaces what was there.
    auto::stopped(&mut app);
    app.position = 400.0;
    app.touched(target, 0.9);
    app.position = 1500.0;
    app.touched(target, 0.1);
    let pts: Vec<(u64, f32)> = app.project.automation_clip(id).unwrap().envelope.points.iter().map(|p| (p.time, p.value)).collect();
    assert!(!pts.iter().any(|p| p.0 > 400 && p.0 < 1500), "{pts:?}");
}

#[test]
fn piano_roll_add_move_resize_and_keys() {
    let mut app = app();
    app.project.grid = Grid::Division(16);
    let _ = app.update(roll::Message::Add { start: 240, key: 60 }.into());
    let _ = app.update(roll::Message::Drag { ticks: 250.0, keys: 2, bypass: false }.into());
    let _ = app.update(roll::Message::End.into());
    let notes = app.project.pattern(app.selected_pattern).unwrap().notes(app.selected_channel.unwrap()).to_vec();
    assert_eq!((notes[0].start, notes[0].key), (480, 62));

    let _ = app.update(roll::Message::Begin { index: 0, edge: Some(timeline::Edge::End), pick: timeline::Pick::Replace }.into());
    let _ = app.update(roll::Message::Drag { ticks: 480.0, keys: 0, bypass: false }.into());
    let _ = app.update(roll::Message::End.into());
    let notes = app.project.pattern(app.selected_pattern).unwrap().notes(app.selected_channel.unwrap()).to_vec();
    assert_eq!(notes[0].length, 240 + 480);
    assert_eq!(app.piano_roll.length, 720);

    focus(&mut app, Panel::PianoRoll);
    let _ = app.update(press(Code::ArrowUp, Key::Named(keyboard::key::Named::ArrowUp), Modifiers::SHIFT));
    let notes = app.project.pattern(app.selected_pattern).unwrap().notes(app.selected_channel.unwrap()).to_vec();
    assert_eq!(notes[0].key, 74);
    let _ = app.update(roll::Message::Velocity(0, -0.3).into());
    let notes = app.project.pattern(app.selected_pattern).unwrap().notes(app.selected_channel.unwrap()).to_vec();
    assert!((notes[0].velocity - 0.5).abs() < 1e-6);
    let _ = app.update(roll::Message::Drag { ticks: 0.0, keys: 0, bypass: false }.into());
    if let Some(note) = app.project.pattern_mut(app.selected_pattern).unwrap().notes_mut(app.selected_channel.unwrap()).first_mut() {
        note.start = 500;
    }
    let _ = app.update(press(Code::KeyQ, char_key("q"), Modifiers::empty()));
    let notes = app.project.pattern(app.selected_pattern).unwrap().notes(app.selected_channel.unwrap()).to_vec();
    assert_eq!(notes[0].start, 480);
    let _ = app.update(press(Code::Backspace, Key::Named(keyboard::key::Named::Backspace), Modifiers::empty()));
    assert!(app.project.pattern(app.selected_pattern).unwrap().notes(app.selected_channel.unwrap()).is_empty());
}

#[test]
fn piano_roll_edits_the_picked_channel() {
    let mut app = app();
    let first = app.selected_channel.unwrap();
    let _ = app.update(crate::panels::channel_rack::Message::AddSynth.into());
    let second = app.selected_channel.unwrap();
    let _ = app.update(roll::Message::Channel(first).into());
    let _ = app.update(roll::Message::Add { start: 0, key: 60 }.into());
    let _ = app.update(roll::Message::End.into());
    let _ = app.update(roll::Message::Channel(second).into());
    assert_eq!(app.selected_channel, Some(second));
    assert!(app.piano_roll.selected.is_empty());
    let _ = app.update(roll::Message::Add { start: 480, key: 64 }.into());
    let _ = app.update(roll::Message::End.into());
    let pattern = app.project.pattern(app.selected_pattern).unwrap();
    assert_eq!(pattern.notes(first).iter().map(|n| n.key).collect::<Vec<_>>(), vec![60]);
    assert_eq!(pattern.notes(second).iter().map(|n| n.key).collect::<Vec<_>>(), vec![64]);
}

#[test]
fn each_pattern_sets_its_own_length_and_can_shrink() {
    let mut app = app();
    let bar = app.project.signature.ticks_per_bar();
    let first = app.selected_pattern;
    let _ = app.update(Message::PatternBars(3));
    let _ = app.update(Message::NewPattern);
    let second = app.selected_pattern;
    assert_eq!(app.project.pattern(first).unwrap().length, bar * 3);
    assert_eq!(app.project.pattern(second).unwrap().length, bar);

    // Placing a note past the end grows the pattern; the ruler drag shrinks it
    // again as one undo step.
    let _ = app.update(roll::Message::Add { start: bar * 5, key: 60 }.into());
    let _ = app.update(roll::Message::End.into());
    assert_eq!(app.project.pattern(second).unwrap().length, bar * 6);
    let _ = app.update(roll::Message::PatternEnd(bar as f64 * 2.4).into());
    let _ = app.update(roll::Message::PatternEnd(bar as f64 * 1.8).into());
    let _ = app.update(Message::EndEdit);
    assert_eq!(app.project.pattern(second).unwrap().length, bar * 2);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.pattern(second).unwrap().length, bar * 6);

    // Editing a note inside a shortened pattern does not grow it back.
    let _ = app.update(roll::Message::PatternEnd(bar as f64 * 2.0).into());
    let _ = app.update(Message::EndEdit);
    let _ = app.update(roll::Message::Add { start: 0, key: 64 }.into());
    let _ = app.update(roll::Message::End.into());
    assert_eq!(app.project.pattern(second).unwrap().length, bar * 2);
}

#[test]
fn bpm_field_applies_only_on_submit_or_focus_loss() {
    let mut app = app();
    let before = app.project.bpm;
    let (revision, undo) = (app.revision, app.undo.len());
    for text in ["", "2", "25", "250"] {
        let _ = app.update(Message::SetBpm(text.into()));
        assert_eq!(app.bpm_text.as_deref(), Some(text));
        assert_eq!(app.project.bpm, before);
        assert_eq!((app.revision, app.undo.len(), app.dirty), (revision, undo, false));
    }
    let _ = app.update(Message::MousePressed);
    let _ = app.update(Message::BpmFocused(true));
    assert_eq!(app.project.bpm, before);
    let _ = app.update(Message::BpmFocused(false));
    assert_eq!(app.project.bpm, 250.0);
    assert_eq!(app.undo.len(), undo + 1);
    let _ = app.update(Message::Action(Action::Undo));
    let _ = app.update(Message::SetBpm("95.5".into()));
    let _ = app.update(Message::BpmDone);
    assert_eq!((app.project.bpm, app.bpm_text.clone()), (95.5, None));
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.bpm, before);
    let (revision, undo) = (app.revision, app.undo.len());
    for text in ["", "NaN", "0.5", "1000"] {
        let _ = app.update(Message::SetBpm(text.into()));
        let _ = app.update(Message::BpmDone);
        assert_eq!(app.project.bpm, before);
        assert_eq!((app.revision, app.undo.len()), (revision, undo));
    }
    for bpm in [1.0, 999.0] {
        let _ = app.update(Message::SetBpm(bpm.to_string()));
        let _ = app.update(Message::BpmDone);
        assert_eq!(app.project.bpm, bpm);
    }
}

#[test]
fn mixer_routes_insert_outputs_without_loops() {
    let mut app = app();
    let [a, b] = [1, 2].map(|i| app.project.mixer.inserts[i].id);
    let _ = app.update(crate::panels::mixer::Message::Output(a, b).into());
    assert_eq!(app.project.mixer.output(a), Some(b));
    let _ = app.update(crate::panels::mixer::Message::Output(b, a).into());
    assert_eq!(app.project.mixer.output(b), Some(daw_model::MASTER));
    assert!(app.status.contains("back into itself"), "{}", app.status);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.mixer.output(a), Some(daw_model::MASTER));
}

#[test]
fn moving_a_track_keeps_its_clips_and_mute_and_undoes_in_one_step() {
    let mut app = app();
    app.project.playlist.tracks[1].mute = true;
    let source = ClipSource::Pattern(app.selected_pattern);
    for (i, track) in [0, 1, 2, 3, 4, 1].into_iter().enumerate() {
        app.project.add_clip(track, i as u64 * 960, source);
    }
    let before = app.project.playlist.clone();
    let _ = app.update(list::Message::SelectTrack(1).into());
    for to in [1, before.tracks.len()] {
        let _ = app.update(list::Message::MoveTrack { from: 1, to }.into());
    }
    assert!(app.undo.is_empty());
    let _ = app.update(list::Message::MoveTrack { from: 1, to: 3 }.into());
    let mut expected = before.clone();
    expected.tracks[1..=3].rotate_left(1);
    for (clip, track) in expected.clips.iter_mut().zip([0, 3, 1, 2, 4, 3]) {
        clip.track = track;
    }
    assert_eq!(app.project.playlist, expected);
    assert_eq!(app.playlist.selected_track, Some(3));
    assert_eq!(app.undo.len(), 1);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.playlist, before);
    assert_eq!(app.playlist.selected_track, Some(1));
    let _ = app.update(Message::Action(Action::Redo));
    assert_eq!(app.project.playlist, expected);
    assert_eq!(app.playlist.selected_track, Some(3));
    let _ = app.update(list::Message::MoveTrack { from: 3, to: 1 }.into());
    assert_eq!(app.project.playlist, before);
}

#[test]
fn alt_scroll_zooms_key_and_track_height_around_the_cursor() {
    let mut app = app();
    let (top, height) = (app.piano_roll.top_key, app.piano_roll.key_height);
    let y = timeline::RULER_HEIGHT + height * 10.0; // ten keys below the top
    let _ = app.update(roll::Message::ZoomKeys { steps: 3.0, y }.into());
    assert!(app.piano_roll.key_height > height);
    let key_under = app.piano_roll.top_key as f32 - (y - timeline::RULER_HEIGHT) / app.piano_roll.key_height;
    assert!((key_under - (top as f32 - 10.0)).abs() <= 1.0, "{key_under}");
    let _ = app.update(roll::Message::ZoomKeys { steps: -100.0, y }.into());
    assert_eq!(app.piano_roll.key_height, 6.0);

    let height = app.playlist.track_height;
    let _ = app.update(list::Message::ZoomTracks { steps: 2.0, y: 100.0 }.into());
    assert!(app.playlist.track_height > height);
    let _ = app.update(list::Message::ZoomTracks { steps: 100.0, y: 100.0 }.into());
    assert_eq!(app.playlist.track_height, 120.0);
}

#[test]
fn automation_clips_size_like_patterns() {
    let mut app = app();
    let bar = app.project.signature.ticks_per_bar();
    let _ = app.update(Message::Automate(Target::Tempo));
    let id = app.automation.clip.unwrap();
    let length = |app: &App| app.project.automation_clip(id).unwrap().length;
    let _ = app.update(auto::Message::Bars(3).into());
    assert_eq!(length(&app), bar * 3);

    let _ = app.update(auto::Message::Add { time: bar as f64 * 4.5, value: 0.5, bypass: true }.into());
    let _ = app.update(auto::Message::End.into());
    assert_eq!(length(&app), bar * 5);
    let _ = app.update(auto::Message::ClipEnd(bar as f64 * 1.2).into());
    let _ = app.update(Message::EndEdit);
    assert_eq!(length(&app), bar);
    let _ = app.update(auto::Message::Add { time: 10.0, value: 0.5, bypass: true }.into());
    let _ = app.update(auto::Message::End.into());
    assert_eq!(length(&app), bar);
}

#[test]
fn playlist_place_move_duplicate_and_loop() {
    let mut app = app();
    let bar = app.project.signature.ticks_per_bar();
    let _ = app.update(list::Message::Add { start: 0, track: 2 }.into());
    let _ = app.update(list::Message::Drag { ticks: bar as f64 + 30.0, tracks: 1, bypass: false }.into());
    let _ = app.update(list::Message::End.into());
    let clip = app.project.playlist.clips[0].clone();
    assert_eq!((clip.start, clip.track), (bar, 3));

    focus(&mut app, Panel::Playlist);
    let _ = app.update(press(Code::KeyD, char_key("d"), Modifiers::COMMAND));
    assert_eq!(app.project.playlist.clips.len(), 2);
    assert_eq!(app.project.playlist.clips[1].start, bar + clip.length);

    let id = app.project.playlist.clips[0].id;
    let _ = app.update(list::Message::Split(id, bar as f64 + 500.0).into());
    let halves: Vec<_> = app.project.playlist.clips.iter().filter(|c| c.track == 3 && c.start < bar * 2).map(|c| (c.start, c.length, c.offset)).collect();
    assert!(halves.contains(&(bar, 480, 0)) && halves.contains(&(bar + 480, clip.length - 480, 480)), "{halves:?}");

    let _ = app.update(list::Message::Loop(Some((10.0, bar as f64 * 2.0 + 5.0))).into());
    assert_eq!(app.project.playlist.loop_range, Some((0, bar * 2)));
    let _ = app.update(list::Message::Loop(None).into());
    assert_eq!(app.project.playlist.loop_range, None);
}

#[test]
fn hjkl_and_arrows_dispatch_the_same_tiling_actions() {
    use daw_model::layout::Direction::*;
    let keymap = crate::keys::Keymap::default();
    for (letter, arrow, direction) in [
        (Code::KeyH, Code::ArrowLeft, Left), (Code::KeyJ, Code::ArrowDown, Down),
        (Code::KeyK, Code::ArrowUp, Up), (Code::KeyL, Code::ArrowRight, Right),
    ] {
        for code in [letter, arrow] {
            let action = |mods| {
                let Message::Key(event, _) = press(code, Key::Unidentified, mods) else { unreachable!() };
                keymap.action(&event, false)
            };
            assert_eq!(action(Modifiers::COMMAND), Some(Action::Focus(direction)));
            assert_eq!(action(Modifiers::COMMAND | Modifiers::SHIFT), Some(Action::Swap(direction)));
            assert_eq!(action(Modifiers::empty()), None);
        }
    }
}

#[test]
fn tiling_actions_through_keys() {
    let mut app = app();
    let tiles = app.layout().leaves().len();
    let primary = Modifiers::COMMAND;
    let _ = app.update(press(Code::KeyB, char_key("B"), primary | Modifiers::SHIFT));
    let _ = app.update(press(Code::Enter, Key::Named(keyboard::key::Named::Enter), primary));
    assert_eq!(app.layout().leaves().len(), tiles + 1);
    assert_eq!(app.focused_panel(), Panel::Mixer, "first panel not on screen");
    let _ = app.update(press(Code::KeyF, char_key("f"), primary));
    assert!(app.layout().zoomed);
    let _ = app.update(press(Code::KeyF, char_key("f"), primary));
    let _ = app.update(press(Code::KeyW, char_key("w"), primary));
    assert_eq!(app.layout().leaves().len(), tiles);
    let _ = app.update(press(Code::Digit3, char_key("3"), primary));
    assert_eq!(app.project.workspaces.active, 2);
    assert_eq!(app.split_axis, Axis::Vertical);
}

#[test]
fn tab_switches_playback_mode_but_leaves_text_input_alone() {
    let mut app = app();
    let original = app.mode;
    let tab = || press(Code::Tab, Key::Named(keyboard::key::Named::Tab), Modifiers::empty());
    let _ = app.update(tab());
    assert_ne!(app.mode, original);
    let _ = app.update(tab());
    assert_eq!(app.mode, original);

    let Message::Key(event, _) = tab() else { unreachable!() };
    let _ = app.update(Message::Key(event, true));
    assert_eq!(app.mode, original, "captured Tab belongs to the focused widget");
    let _ = app.update(press(Code::Tab, Key::Named(keyboard::key::Named::Tab), Modifiers::SHIFT));
    assert_eq!(app.mode, original, "Shift+Tab is not playback switching");
    let _ = app.update(press(Code::KeyS, char_key("ß"), Modifiers::ALT));
    assert_eq!(app.mode, original, "the old Alt+S default is removed");
}

#[test]
fn primary_recording_keys_keep_midi_and_automation_separate() {
    let mut app = app();
    let primary = Modifiers::COMMAND;
    let _ = app.update(press(Code::KeyR, char_key("r"), primary));
    assert!(app.record);
    assert!(!app.midi.recording);
    let _ = app.update(press(Code::KeyR, char_key("R"), primary | Modifiers::SHIFT));
    assert!(app.record);
    assert!(app.midi.recording);
}

#[test]
fn playlist_consolidation_uses_primary_shift_c_without_replacing_copy() {
    let mut app = app();
    *app.layout_mut() = daw_model::layout::Layout::single(Panel::Playlist);
    let primary = Modifiers::COMMAND;
    // No selected clips: dispatch reaches validation without starting a render.
    for text in ["c", "C"] {
        app.status.clear();
        let _ = app.update(press(Code::KeyC, char_key(text), primary | Modifiers::SHIFT));
        assert_eq!(app.status, "consolidation failed: select pattern or audio clips first");
    }

    let clip = app.project.add_clip(0, 0, ClipSource::Pattern(app.selected_pattern));
    app.playlist.selected = vec![clip];
    let _ = app.update(press(Code::KeyC, char_key("c"), primary));
    let _ = app.update(press(Code::KeyV, char_key("v"), primary));
    assert_eq!(app.project.playlist.clips.len(), 2);
    assert!(app.project.playlist.clips.iter().all(|c| c.source == ClipSource::Pattern(app.selected_pattern)));
    app.status = "unchanged".into();
    let _ = app.update(press(Code::KeyC, char_key("c"), primary | Modifiers::ALT));
    assert_eq!(app.status, "unchanged", "the old chord no longer starts consolidation");
    assert!(!app.rendering.busy());
}

#[test]
fn save_open_and_export() {
    let dir = std::env::temp_dir().join(format!("daw-app-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = app();
    let channel = app.project.channels[0].id;
    let pattern = app.selected_pattern;
    let _ = app.update(crate::panels::channel_rack::Message::Steps { id: channel, from: 0, to: 0, on: true }.into());
    let _ = app.update(list::Message::Add { start: 0, track: 0 }.into());
    let _ = app.update(list::Message::End.into());
    let _ = app.update(Message::Automate(Target::ChannelVolume(channel)));

    let path = dir.join("song.dawproj");
    let _ = app.update(Message::SavedAs(Some(path.clone())));
    wait_saves(&mut app);
    assert!(!app.dirty);
    let saved = app.project.clone();

    let mut other = self::app();
    other.open(path);
    assert_eq!(other.project.patterns, saved.patterns);
    assert_eq!(other.project.automation, saved.automation);
    assert_eq!(other.selected_pattern, pattern);

    let wav = dir.join("song.wav");
    let _ = other.update(Message::Exported(Some(wav.clone())));
    wait_renders(&mut other);
    let reader = hound::WavReader::open(&wav).unwrap();
    assert!(reader.duration() > 0, "{}", other.status);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn settings_capture_rebinds_and_saves() {
    let mut app = app();
    let layout = app.layout().clone();
    let _ = app.update(Message::Action(Action::Settings));
    assert!(app.settings.open);
    // Settings opens over the workspace without replacing a tile.
    assert_eq!(app.layout(), &layout);

    let _ = app.update(crate::panels::settings::Message::Capture("zoom").into());
    // Modifier keys alone wait for the rest of the chord.
    let primary_key = if cfg!(target_os = "macos") { Code::SuperLeft } else { Code::ControlLeft };
    let _ = app.update(press(primary_key, Key::Unidentified, Modifiers::COMMAND));
    assert_eq!(app.settings.capturing, Some("zoom"));
    let _ = app.update(press(Code::ArrowLeft, Key::Named(keyboard::key::Named::ArrowLeft), Modifiers::COMMAND));
    assert_eq!(app.settings.capturing, None);
    assert!(app.status.contains("moved from focus left"), "{}", app.status);

    // The new chord now zooms instead of moving focus.
    let _ = app.update(press(Code::ArrowLeft, Key::Named(keyboard::key::Named::ArrowLeft), Modifiers::COMMAND));
    assert!(app.layout().zoomed);

    let saved = std::fs::read_to_string(&app.config_path).unwrap();
    let config: crate::config::Config = serde_json::from_str(&saved).unwrap();
    let primary = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
    assert_eq!(config.keys["zoom"], vec![format!("{primary}+f"), format!("{primary}+left")]);
    assert_eq!(config.keys["focus-left"], vec![format!("{primary}+h")]);

    // Escape cancels a capture without binding anything.
    let _ = app.update(crate::panels::settings::Message::Capture("undo").into());
    let _ = app.update(press(Code::Escape, Key::Named(keyboard::key::Named::Escape), Modifiers::empty()));
    assert_eq!(app.keymap.chords("undo").len(), 1);

    let _ = app.update(crate::panels::settings::Message::ResetAll.into());
    assert_eq!(app.keymap, crate::keys::Keymap::default());
    std::fs::remove_dir_all(app.config_path.parent().unwrap()).unwrap();
}

#[test]
fn delete_key_removes_the_selection_in_each_panel() {
    let mut app = app();
    let delete = || press(Code::Backspace, Key::Named(keyboard::key::Named::Backspace), Modifiers::empty());
    let forward_delete = || press(Code::Delete, Key::Named(keyboard::key::Named::Delete), Modifiers::empty());

    // Channel rack: the selected channel and its notes go.
    let _ = app.update(crate::panels::channel_rack::Message::AddSynth.into());
    let second = app.selected_channel.unwrap();
    focus(&mut app, Panel::ChannelRack);
    let _ = app.update(delete());
    assert!(app.project.channel(second).is_none());
    assert_eq!(app.project.channels.len(), 1);
    assert_eq!(app.selected_channel, Some(app.project.channels[0].id));

    // Mixer: the selected insert goes and its channel falls back to the master.
    let insert = app.project.channels[0].insert;
    app.selected_insert = insert;
    focus(&mut app, Panel::Mixer);
    let _ = app.update(forward_delete());
    assert!(app.project.mixer.insert(insert).is_none());
    assert_eq!(app.project.channels[0].insert, daw_model::MASTER);
    // The master stays.
    app.selected_insert = daw_model::MASTER;
    let _ = app.update(delete());
    assert!(app.project.mixer.insert(daw_model::MASTER).is_some());
    assert!(app.status.contains("nothing selected"), "{}", app.status);

    // Playlist: selected clips first, then the selected track.
    let tracks = app.project.playlist.tracks.len();
    let _ = app.update(list::Message::Add { start: 0, track: 1 }.into());
    let _ = app.update(list::Message::End.into());
    let _ = app.update(list::Message::Add { start: 0, track: 2 }.into());
    let _ = app.update(list::Message::End.into());
    focus(&mut app, Panel::Playlist);
    let _ = app.update(delete());
    assert_eq!(app.project.playlist.clips.len(), 1);
    let _ = app.update(list::Message::SelectTrack(0).into());
    let _ = app.update(delete());
    assert_eq!(app.project.playlist.tracks.len(), tracks - 1);
    assert_eq!(app.project.playlist.clips[0].track, 0);

    // Undo brings the track back.
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.playlist.tracks.len(), tracks);

    // Delete is a normal binding and can be changed.
    assert_eq!(app.keymap.chords("delete").iter().map(|c| c.to_string()).collect::<Vec<_>>(), vec!["delete", "forwarddelete"]);
}

#[test]
fn play_starts_from_pattern_or_song_marker_and_pause_returns_there() {
    let mut app = app();
    assert_eq!(app.mode, PlayMode::Song, "projects start in song mode");
    let _ = app.update(Message::Action(Action::ToggleMode));
    assert!(matches!(app.mode, PlayMode::Pattern(_)));
    let _ = app.update(Message::Action(Action::PlayPause));
    app.position = 1234.0;
    let _ = app.update(Message::Action(Action::PlayPause));
    assert_eq!(app.position, 0.0);
    let _ = app.update(Message::Action(Action::PlayPause));
    assert_eq!(app.position, 0.0);
    let _ = app.update(Message::Action(Action::PlayPause));

    // Clicking the ruler switches to song mode and sets a snapped marker.
    app.project.grid = Grid::Beat;
    let _ = app.update(list::Message::Seek(2000.0).into());
    assert_eq!(app.mode, PlayMode::Song);
    assert_eq!((app.song_start, app.position), (1920.0, 1920.0));

    let _ = app.update(Message::Action(Action::PlayPause));
    assert!(app.playing);
    app.position = 5000.0; // the playhead moved while playing
    let _ = app.update(Message::Action(Action::PlayPause));
    assert!(!app.playing);
    assert_eq!((app.song_start, app.position), (1920.0, 1920.0));

    // Play again starts from the same marker.
    app.position = 7000.0;
    let _ = app.update(Message::Action(Action::PlayPause));
    assert_eq!(app.position, 1920.0);
    let _ = app.update(Message::Action(Action::PlayPause));

    // Escape stops and moves the marker back to the start.
    let _ = app.update(Message::Action(Action::Stop));
    assert_eq!((app.song_start, app.position), (0.0, 0.0));

    // The piano roll ruler does the same for the pattern and switches back.
    let _ = app.update(roll::Message::Seek(1000.0).into());
    assert_eq!(app.mode, PlayMode::Pattern(app.selected_pattern));
    assert_eq!((app.pattern_start, app.position), (960.0, 960.0));
    let _ = app.update(Message::Action(Action::PlayPause));
    app.position = 1500.0;
    let _ = app.update(Message::Action(Action::PlayPause));
    assert_eq!((app.pattern_start, app.position), (960.0, 960.0));

    // A marker past a shortened pattern's end plays from the top.
    let _ = app.update(roll::Message::Seek(bar_ticks(&app) * 1.5).into());
    let _ = app.update(Message::PatternBars(1));
    let _ = app.update(Message::Action(Action::PlayPause));
    assert_eq!(app.position, 0.0);
    let _ = app.update(Message::Action(Action::PlayPause));
    let _ = app.update(Message::Action(Action::Stop));
    assert_eq!(app.pattern_start, 0.0);
}

fn bar_ticks(app: &App) -> f64 {
    app.project.signature.ticks_per_bar() as f64
}

#[test]
fn new_and_open_ask_to_save_unsaved_changes_first() {
    let dir = std::env::temp_dir().join(format!("daw-replace-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let other = dir.join("other.dawproj");
    std::fs::write(&other, Project::new().to_ron().unwrap()).unwrap();

    // Clean project: New and Open act at once.
    let mut app = app();
    let _ = app.update(Message::Opened(Some(other.clone())));
    assert_eq!(app.path.as_deref(), Some(other.as_path()));
    let _ = app.update(Message::Action(Action::New));
    assert!(app.path.is_none() && app.pending.is_none());

    // Unsaved changes: Cancel keeps the project, Don't Save goes ahead.
    let _ = app.update(Message::NewPattern);
    let _ = app.update(Message::Opened(Some(other.clone())));
    assert_eq!(app.pending, Some(Pending::Open(other.clone())));
    let _ = app.update(Message::SaveChoice(SaveChoice::Cancel));
    assert!(app.pending.is_none() && app.dirty && app.path.is_none());
    let _ = app.update(Message::Action(Action::New));
    assert_eq!(app.pending, Some(Pending::New));
    let _ = app.update(Message::SaveChoice(SaveChoice::Discard));
    assert!(!app.dirty && app.project.patterns.len() == 1);

    // Save writes the current project, then opens the other one.
    let saved = dir.join("saved.dawproj");
    app.path = Some(saved.clone());
    let _ = app.update(Message::NewPattern);
    let _ = app.update(Message::Opened(Some(other.clone())));
    let _ = app.update(Message::SaveChoice(SaveChoice::Save));
    wait_saves(&mut app);
    assert_eq!(crate::project_files::load(&saved).unwrap().patterns.len(), 2);
    assert_eq!(app.path.as_deref(), Some(other.as_path()));
    assert!(!app.dirty && app.pending.is_none());
}

#[test]
fn closing_prompts_only_with_unsaved_changes_and_saves_before_quitting() {
    let dir = std::env::temp_dir().join(format!("daw-close-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    // Clean project: no prompt.
    let mut app = app();
    let _ = app.update(Message::CloseRequested);
    assert!(app.pending.is_none());

    // Unsaved changes: the prompt opens once, and Cancel keeps everything.
    let _ = app.update(Message::NewPattern);
    assert!(app.dirty);
    let _ = app.update(Message::CloseRequested);
    assert_eq!(app.pending, Some(Pending::Close));
    let _ = app.update(Message::SaveChoice(SaveChoice::Cancel));
    assert!(app.pending.is_none() && app.dirty);

    // Save with a known path writes the file before quitting.
    let path = dir.join("close.dawproj");
    app.path = Some(path.clone());
    let _ = app.update(Message::CloseRequested);
    let _ = app.update(Message::SaveChoice(SaveChoice::Save));
    wait_saves(&mut app);
    assert!(!app.dirty);
    assert_eq!(crate::project_files::load(&path).unwrap().patterns.len(), 2);

    // A failed save keeps the app open with the changes.
    let _ = app.update(Message::NewPattern);
    app.path = Some(dir.join("missing-dir").join("x.dawproj"));
    let _ = app.update(Message::CloseRequested);
    let _ = app.update(Message::SaveChoice(SaveChoice::Save));
    wait_saves(&mut app);
    assert!(app.dirty && app.pending.is_none());
    assert!(app.status.contains("save failed"), "{}", app.status);

    // Untitled project: cancelling the save dialog keeps the app open.
    app.path = None;
    let _ = app.update(Message::CloseRequested);
    let _ = app.update(Message::SavedAsThenContinue(None));
    assert!(app.dirty && app.pending.is_none());

    // Plugin parameter edits count as unsaved changes.
    let mut clean = self::app();
    clean.touched(Target::Tempo, 0.5);
    assert!(clean.dirty);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn right_click_menu_renames_and_deletes() {
    use crate::menu::{Item, Message as Menu};
    let mut app = app();
    let rename = |app: &mut App, item: Item, name: &str| {
        let _ = app.update(Menu::Open(item).into());
        let _ = app.update(Menu::Rename.into());
        let _ = app.update(Menu::Input(name.into()).into());
        let _ = app.update(Menu::Close.into());
    };

    let channel = app.project.channels[0].id;
    rename(&mut app, Item::Channel(channel), "  bass ");
    assert_eq!(app.project.channel(channel).unwrap().name, "bass");
    assert!(app.menu.is_none());

    let pattern = app.project.patterns[0].id;
    rename(&mut app, Item::Pattern(pattern), "verse");
    assert_eq!(app.project.pattern(pattern).unwrap().name, "verse");

    let insert = app.project.mixer.inserts[2].id;
    rename(&mut app, Item::Insert(insert), "drums bus");
    assert_eq!(app.project.mixer.insert(insert).unwrap().name, "drums bus");
    assert_eq!(app.selected_insert, insert, "right click selects the insert");

    rename(&mut app, Item::Track(3), "lead");
    assert_eq!(app.project.playlist.tracks[3].name, "lead");

    // Blank names and Escape leave the name alone.
    rename(&mut app, Item::Track(3), "   ");
    assert_eq!(app.project.playlist.tracks[3].name, "lead");
    let _ = app.update(Menu::Open(Item::Track(3)).into());
    let _ = app.update(Menu::Rename.into());
    let _ = app.update(Menu::Input("nope".into()).into());
    let _ = app.update(press(Code::Escape, Key::Named(keyboard::key::Named::Escape), Modifiers::empty()));
    assert!(app.menu.is_none());
    assert_eq!(app.project.playlist.tracks[3].name, "lead");

    // Each rename is one undo step.
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.playlist.tracks[3].name, "track 4");

    // Menu entries act on the item that was right-clicked.
    let tracks = app.project.playlist.tracks.len();
    let _ = app.update(Menu::Open(Item::Track(5)).into());
    let _ = app.update(Menu::Choose(Box::new(list::Message::DeleteTrack.into())).into());
    assert_eq!(app.project.playlist.tracks.len(), tracks - 1);
    assert!(app.menu.is_none());
}

/// Write a mono WAV of `frames` frames at 48 kHz.
fn write_wav(path: &std::path::Path, frames: usize) {
    let spec = hound::WavSpec { channels: 1, sample_rate: 48_000, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..frames {
        writer.write_sample((i as f32 * 0.01).sin() * 0.5).unwrap();
    }
    writer.finalize().unwrap();
}

#[test]
fn recorded_takes_become_clips_at_their_start_and_undo() {
    let dir = std::env::temp_dir().join(format!("daw-take-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = app();
    app.path = Some(dir.join("song.dawproj"));
    app.project.bpm = 120.0;
    let channels = app.project.channels.len();
    // One second of stereo input.
    let take = daw_engine::input::Take { start: 1920.0, channels: 2, sample_rate: 48_000, samples: vec![0.25; 96_000] };
    let path = app.place_take(take).unwrap().expect("a take");
    assert_eq!(path, dir.join("recordings").join("take 1.wav"));

    let reader = hound::WavReader::open(&path).unwrap();
    assert_eq!((reader.spec().channels, reader.duration()), (2, 48_000));
    let channel = app.project.channels.last().unwrap();
    assert_eq!(channel.source, daw_model::Source::Audio { path: path.to_string_lossy().into_owned() });
    let clip = app.project.playlist.clips.last().unwrap();
    assert_eq!((clip.source, clip.start, clip.length, clip.offset), (ClipSource::Audio(channel.id), 1920, 1920, 0));

    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.channels.len(), channels);
    assert!(app.project.playlist.clips.is_empty());

    let empty = daw_engine::input::Take { start: 0.0, channels: 1, sample_rate: 48_000, samples: Vec::new() };
    assert_eq!(app.place_take(empty), Ok(None));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn dropped_audio_places_a_clip_that_trims_from_both_edges() {
    let dir = std::env::temp_dir().join(format!("daw-import-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("vocal.wav");
    write_wav(&wav, 48_000);
    let mut app = app();
    app.project.bpm = 120.0;
    let _ = app.update(Message::Dropped(wav.clone()));
    let channel = app.project.channels.last().unwrap().clone();
    assert_eq!(channel.name, "vocal");
    let clip = app.project.playlist.clips[0].clone();
    // One second at 120 bpm is two beats.
    assert_eq!((clip.start, clip.length, clip.source), (0, 1920, ClipSource::Audio(channel.id)));

    let drag = |app: &mut App, edge, ticks| {
        let _ = app.update(list::Message::Begin { id: clip.id, edge, pick: timeline::Pick::Replace }.into());
        let _ = app.update(list::Message::Drag { ticks, tracks: 0, bypass: true }.into());
        let _ = app.update(list::Message::End.into());
        let clip = &app.project.playlist.clips[0];
        (clip.start, clip.length, clip.offset)
    };
    assert_eq!(drag(&mut app, Some(list::Edge::Start), 480.0), (480, 1440, 480));
    assert_eq!(drag(&mut app, Some(list::Edge::End), 5000.0), (480, 1440, 480), "stops at the file end");
    assert_eq!(drag(&mut app, Some(list::Edge::Start), -2000.0), (0, 1920, 0), "stops at the file start");
    assert_eq!(drag(&mut app, None, 960.0), (960, 1920, 0));

    // The brush is now the audio channel, so a click places the whole file.
    let _ = app.update(list::Message::Add { start: 7680, track: 0 }.into());
    let _ = app.update(list::Message::End.into());
    let added = app.project.playlist.clips.last().unwrap();
    assert_eq!((added.start, added.length, added.source), (7680, 1920, ClipSource::Audio(channel.id)));
    std::fs::remove_dir_all(&dir).unwrap();
}

fn midi_packet(app: &App, tick: f64, velocity: f32) -> crate::midi::Packet {
    let channel = app.project.channels[0].id;
    crate::midi::Packet { midi_channel: 0, channel, node: channel.0, key: 64, velocity, tick, elapsed: tick, recording: true }
}

#[test]
fn midi_recording_splits_looped_notes_and_keeps_original_channel() {
    let mut app = app();
    let pattern = app.selected_pattern;
    app.mode = PlayMode::Pattern(pattern);
    app.midi.recording = true;
    let bar = app.project.signature.ticks_per_bar();
    app.midi_packet(midi_packet(&app, (bar - 240) as f64, 0.7));
    app.selected_channel = Some(app.project.add_channel("other", daw_model::Source::Synth(Default::default())));
    let mut off = midi_packet(&app, 120.0, 0.0);
    off.elapsed = (bar + 120) as f64;
    app.midi_packet(off);
    let notes = app.project.pattern(pattern).unwrap().notes(app.project.channels[0].id);
    assert_eq!(notes.len(), 2);
    assert_eq!((notes[0].start, notes[0].length, notes[0].key, notes[0].velocity), (0, 120, 64, 0.7));
    assert_eq!((notes[1].start, notes[1].length), (bar - 240, 240));
    let _ = app.update(Message::Action(Action::Undo));
    assert!(app.project.pattern(pattern).unwrap().notes(app.project.channels[0].id).is_empty());
}

#[test]
fn song_midi_recording_creates_and_grows_one_take() {
    let mut app = app();
    app.mode = PlayMode::Song;
    app.song_start = 960.0;
    app.midi.recording = true;
    let count = app.project.patterns.len();
    app.midi_packet(midi_packet(&app, 1020.0, 1.0));
    app.midi_packet(midi_packet(&app, 1500.0, 0.0));
    app.midi_packet(midi_packet(&app, 6000.0, 0.5));
    app.midi_packet(midi_packet(&app, 10000.0, 0.0));
    assert_eq!(app.project.patterns.len(), count + 1);
    let pattern = app.project.patterns.last().unwrap();
    let notes = pattern.notes(app.project.channels[0].id);
    assert_eq!((notes[0].start, notes[0].length), (60, 480));
    assert_eq!((notes[1].start, notes[1].length), (5040, 4000));
    let clip = app.project.playlist.clips.last().unwrap();
    assert_eq!(clip.start, 960);
    assert_eq!(clip.source, ClipSource::Pattern(pattern.id));
    assert_eq!(clip.length, pattern.length);
    assert!(pattern.length >= notes[1].end());
}

#[test]
fn audio_pitch_prepares_only_the_released_value_and_undoes_once() {
    let dir = std::env::temp_dir().join(format!("daw-pitch-drag-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let wav = dir.join("clip.wav");
    write_wav(&wav, 48_000);
    let mut app = app();
    app.import_audio(&wav, 0).unwrap();
    let first = app.project.playlist.clips[0].id;
    let ClipSource::Audio(channel) = app.project.playlist.clips[0].source else { panic!("audio clip") };
    let second = app.project.add_audio_clip(0, 1920, channel, 1920);
    let third = app.project.add_audio_clip(0, 3840, channel, 1920);
    app.playlist.selected = vec![first, second];
    app.dirty = false;
    let (revision, undo) = (app.revision, app.undo.len());
    let daw_model::Source::Audio { path } = &app.project.channel(channel).unwrap().source else { panic!("audio source") };
    let path = path.clone();
    let shifted = |pitch| daw_engine::audio::cache_key(&path, daw_model::AudioEdit { semitones: pitch, ..Default::default() });
    for pitch in [1.0, 4.0, 7.0] {
        let _ = app.update(list::Message::AudioPitch(pitch).into());
        assert_eq!(app.playlist.pitch_edit, Some((vec![first, second], pitch)));
        assert!(app.project.playlist.clips.iter().all(|c| c.audio.semitones == 0.0));
        assert!(app.session.waveform(&shifted(pitch)).is_none());
        assert_eq!((app.revision, app.undo.len(), app.dirty), (revision, undo, false));
    }
    // An unrelated refresh during the drag must still use the committed pitch.
    app.refresh();
    assert!(app.session.waveform(&shifted(7.0)).is_none());
    app.playlist.selected = vec![third];
    let _ = app.update(list::Message::AudioPitchDone.into());
    assert!(app.playlist.pitch_edit.is_none());
    assert_eq!(app.project.playlist.clips.iter().map(|c| c.audio.semitones).collect::<Vec<_>>(), vec![7.0, 7.0, 0.0]);
    assert!(app.session.audio_progress().is_some());
    wait_audio(&mut app);
    assert!(app.session.waveform(&shifted(7.0)).is_some());
    assert!(app.session.waveform(&shifted(1.0)).is_none());
    assert!(app.session.waveform(&shifted(4.0)).is_none());
    assert_eq!((app.revision, app.undo.len(), app.dirty), (revision + 1, undo + 1, true));

    app.playlist.selected = vec![first, second];
    let _ = app.update(list::Message::AudioPitch(2.0).into());
    let _ = app.update(list::Message::AudioPitch(7.0).into());
    let _ = app.update(list::Message::AudioPitchDone.into());
    let _ = app.update(list::Message::AudioPitchDone.into());
    assert_eq!((app.revision, app.undo.len()), (revision + 1, undo + 1));

    let _ = app.update(list::Message::AudioPitch(12.0).into());
    let _ = app.update(Message::Action(Action::Undo));
    assert!(app.playlist.pitch_edit.is_none());
    assert!(app.project.playlist.clips.iter().all(|c| c.audio.semitones == 0.0));
    let _ = app.update(list::Message::AudioPitchDone.into());
    assert_eq!((app.revision, app.undo.len()), (revision + 2, undo));
    let _ = app.update(list::Message::AudioPitch(2.0).into());
    let _ = app.update(Message::Key(keyboard::Event::KeyReleased {
        key: Key::Named(keyboard::key::Named::ArrowUp),
        modified_key: Key::Named(keyboard::key::Named::ArrowUp),
        physical_key: Physical::Code(Code::ArrowUp),
        location: Location::Standard,
        modifiers: Modifiers::default(),
    }, true));
    assert!(app.playlist.pitch_edit.is_none());
    assert_eq!(app.project.playlist.clips[0].audio.semitones, 2.0);
    wait_audio(&mut app);
    assert!(app.session.waveform(&shifted(2.0)).is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn selecting_notes_and_clips_preserves_dirty_state_undo_and_redo() {
    let mut app = app();
    let _ = app.update(roll::Message::Add { start: 0, key: 60 }.into());
    let _ = app.update(roll::Message::End.into());
    let clip = app.project.add_clip(0, 0, ClipSource::Pattern(app.selected_pattern));
    let _ = app.update(Message::NewPattern);
    let _ = app.update(Message::Action(Action::Undo));
    app.dirty = false;
    let before = app.project.clone();
    let (revision, undo, redo, updates) = (app.revision, app.undo.len(), app.redo.len(), app.session.song_updates);
    for pick in [timeline::Pick::Replace, timeline::Pick::Toggle, timeline::Pick::Toggle] {
        let _ = app.update(roll::Message::Begin { index: 0, edge: None, pick }.into());
        let _ = app.update(roll::Message::Drag { ticks: 1.0, keys: 0, bypass: false }.into());
        let _ = app.update(roll::Message::End.into());
        let _ = app.update(list::Message::Begin { id: clip, edge: None, pick }.into());
        let _ = app.update(list::Message::Drag { ticks: 1.0, tracks: 0, bypass: false }.into());
        let _ = app.update(list::Message::End.into());
    }
    assert_eq!(app.project, before);
    assert!(!app.dirty);
    assert_eq!((app.revision, app.undo.len(), app.redo.len(), app.session.song_updates), (revision, undo, redo, updates));
    let _ = app.update(list::Message::Begin { id: clip, edge: None, pick: timeline::Pick::Replace }.into());
    let _ = app.update(list::Message::Drag { ticks: 960.0, tracks: 0, bypass: false }.into());
    let _ = app.update(list::Message::Drag { ticks: 0.0, tracks: 0, bypass: false }.into());
    let _ = app.update(list::Message::End.into());
    assert_eq!((app.revision, app.undo.len(), app.redo.len()), (revision, undo, redo));

    let _ = app.update(roll::Message::Begin { index: 0, edge: None, pick: timeline::Pick::Replace }.into());
    let _ = app.update(roll::Message::Drag { ticks: 240.0, keys: 1, bypass: true }.into());
    let _ = app.update(roll::Message::Drag { ticks: 480.0, keys: 2, bypass: true }.into());
    let _ = app.update(roll::Message::End.into());
    assert_eq!(app.undo.len(), undo + 1);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.patterns, before.patterns);
}

#[test]
fn selecting_automation_points_and_handles_preserves_undo_and_dirty_state() {
    let mut app = app();
    let channel = app.selected_channel.unwrap();
    let _ = app.update(Message::Automate(Target::ChannelVolume(channel)));
    let _ = app.update(auto::Message::Add { time: 240.0, value: 0.25, bypass: true }.into());
    let _ = app.update(auto::Message::End.into());
    let _ = app.update(Message::NewPattern);
    let _ = app.update(Message::Action(Action::Undo));
    app.dirty = false;
    let before = app.project.clone();
    let (undo, redo, revision, updates) = (app.undo.len(), app.redo.len(), app.revision, app.session.song_updates);
    for additive in [false, true, true] {
        let _ = app.update(auto::Message::Begin { index: 0, additive }.into());
        let _ = app.update(auto::Message::Drag { ticks: 0.0, value: 0.0, bypass: false }.into());
        let _ = app.update(auto::Message::End.into());
    }
    let _ = app.update(auto::Message::BeginTension(0).into());
    let _ = app.update(auto::Message::Tension(0, 0.0).into());
    let _ = app.update(auto::Message::End.into());
    assert_eq!(app.project, before);
    assert!(!app.dirty);
    assert_eq!((app.undo.len(), app.redo.len(), app.revision, app.session.song_updates), (undo, redo, revision, updates));
    let _ = app.update(auto::Message::Begin { index: 0, additive: false }.into());
    for ticks in [240.0, 480.0] { let _ = app.update(auto::Message::Drag { ticks, value: 0.1, bypass: true }.into()); }
    let _ = app.update(auto::Message::End.into());
    assert_eq!(app.undo.len(), undo + 1);
    let _ = app.update(Message::Action(Action::Undo));
    let _ = app.update(auto::Message::End.into());
    assert_eq!(app.project, before);
    let _ = app.update(auto::Message::BeginTension(0).into());
    for tension in [0.2, 0.4] { let _ = app.update(auto::Message::Tension(0, tension).into()); }
    let _ = app.update(auto::Message::End.into());
    assert_eq!(app.undo.len(), undo + 1);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project, before);
}

#[test]
fn keyboard_note_nudges_create_one_undo_step_and_skip_clamped_moves() {
    let mut app = app();
    focus(&mut app, Panel::PianoRoll);
    let _ = app.update(roll::Message::Add { start: 0, key: 60 }.into());
    let _ = app.update(roll::Message::End.into());
    app.dirty = false;
    let (undo, revision, updates) = (app.undo.len(), app.revision, app.session.song_updates);
    let _ = app.update(press(Code::ArrowLeft, Key::Named(keyboard::key::Named::ArrowLeft), Modifiers::empty()));
    assert!(!app.dirty);
    assert_eq!((app.undo.len(), app.revision, app.session.song_updates), (undo, revision, updates));
    let _ = app.update(press(Code::ArrowRight, Key::Named(keyboard::key::Named::ArrowRight), Modifiers::empty()));
    assert_eq!(app.undo.len(), undo + 1);
    let _ = app.update(Message::Action(Action::Undo));
    let channel = app.selected_channel.unwrap();
    assert_eq!(app.project.pattern(app.selected_pattern).unwrap().notes(channel)[0].start, 0);
}

#[test]
fn live_controls_keep_one_undo_step_without_recompiling_the_song() {
    use crate::panels::{channel_rack as rack, mixer, parameters};
    let mut app = app();
    let channel = app.project.channels[0].id;
    let [from, to] = [1, 2].map(|i| app.project.mixer.inserts[i].id);
    let _ = app.update(mixer::Message::Send(from, to, false).into());
    let updates = app.session.song_updates;
    let undo = app.undo.len();
    for value in [0.2, 0.4, 0.7] { let _ = app.update(mixer::Message::Volume(from, value).into()); }
    let _ = app.update(Message::EndEdit);
    for value in [-0.5, 0.0, 0.5] { let _ = app.update(mixer::Message::Pan(from, value).into()); }
    let _ = app.update(Message::EndEdit);
    for value in [0.2, 0.4, 0.7] { let _ = app.update(mixer::Message::SendLevel(from, to, value).into()); }
    let _ = app.update(Message::EndEdit);
    for value in [0.2, 0.4, 0.7] { let _ = app.update(rack::Message::Volume(channel, value).into()); }
    let _ = app.update(Message::EndEdit);
    let daw_model::Source::Synth(mut synth) = app.project.channel(channel).unwrap().source else { panic!("synth") };
    for cutoff in [0.2, 0.4, 0.6] {
        synth.cutoff = cutoff;
        let _ = app.update(parameters::Message::Synth(channel, synth).into());
    }
    let _ = app.update(Message::EndEdit);
    assert_eq!(app.session.song_updates, updates);
    assert_eq!(app.undo.len(), undo + 5);
    assert_eq!(app.project.mixer.insert(from).unwrap().sends[0].level, 0.7);
    assert_eq!(app.project.channel(channel).unwrap().volume, 0.7);
    let _ = app.update(Message::Action(Action::Undo));
    assert_ne!(app.project.channel(channel).unwrap().source, daw_model::Source::Synth(synth));
    assert_eq!(app.project.channel(channel).unwrap().volume, 0.7);
}

#[test]
fn sidechains_set_up_from_the_destination_report_what_they_drive() {
    use crate::panels::mixer;
    let mut app = app();
    let [source, destination] = [1, 2].map(|i| app.project.mixer.inserts[i].id);
    let plugin = |app: &mut App, sidechain: bool| {
        let id = app.project.add_plugin(daw_model::PluginRef {
            format: daw_model::PluginFormat::Vst3, id: "test".into(), path: String::new(), name: "comp".into(), vendor: String::new(),
        });
        app.session.test_controller(id, Box::new(TestPlugin(0.0, sidechain)));
        app.project.mixer.insert_mut(destination).unwrap().effects.push(id);
    };
    plugin(&mut app, false);
    // "sidechain from" on the destination sends the source's signal there.
    let _ = app.update(mixer::Message::Send(source, destination, true).into());
    assert!(app.status.contains("no effect"), "{}", app.status);
    let _ = app.update(mixer::Message::RemoveSend(source, destination).into());
    plugin(&mut app, true);
    let _ = app.update(mixer::Message::Send(source, destination, true).into());
    assert!(app.status.contains("drives the sidechain of comp"), "{}", app.status);
    assert_eq!(app.project.mixer.sidechain_sources(destination).map(|(i, _)| i.id).collect::<Vec<_>>(), [source]);

    let _ = app.update(mixer::Message::DetectorOnly(source).into());
    assert!(app.project.mixer.insert(source).unwrap().is_detector_only());
    let _ = app.update(mixer::Message::RemoveSend(source, destination).into());
    assert!(!app.project.mixer.insert(source).unwrap().is_detector_only(), "no sidechain left to hear it through");
    let _ = app.update(Message::Action(Action::Undo));
    assert!(app.project.mixer.insert(source).unwrap().is_detector_only());
    let _ = app.update(Message::Action(Action::Undo));
    assert!(!app.project.mixer.insert(source).unwrap().detector_only);
}

#[test]
fn audio_stretch_drag_prepares_only_on_release_and_cancels_on_undo() {
    let dir = std::env::temp_dir().join(format!("daw-stretch-preview-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let wav = dir.join("clip.wav");
    write_wav(&wav, 48_000);
    let mut app = app();
    app.project.bpm = 120.0;
    app.import_audio(&wav, 0).unwrap();
    let clip = app.project.playlist.clips[0].clone();
    let daw_model::Source::Audio { path } = &app.project.channels.last().unwrap().source else { panic!("audio") };
    let path = path.clone();
    app.playlist.stretch_mode = true;
    app.dirty = false;
    let (revision, undo, updates) = (app.revision, app.undo.len(), app.session.song_updates);
    let _ = app.update(list::Message::Begin { id: clip.id, edge: Some(list::Edge::End), pick: timeline::Pick::Replace }.into());
    for ticks in [480.0, 960.0, 1920.0] {
        let _ = app.update(list::Message::Drag { ticks, tracks: 0, bypass: true }.into());
        assert_eq!(app.project.playlist.clips[0], clip);
        let preview = &app.playlist.drag_preview[0];
        assert_eq!(preview.length, clip.length + ticks as u64);
        assert!(app.session.waveform(&daw_engine::audio::cache_key(&path, preview.audio)).is_none());
        assert_eq!((app.revision, app.undo.len(), app.session.song_updates), (revision, undo, updates));
        assert!(!app.dirty);
    }
    app.refresh();
    let _ = app.update(list::Message::End.into());
    wait_audio(&mut app);
    let stretched = &app.project.playlist.clips[0];
    assert_eq!((stretched.length, stretched.audio.stretch), (3840, 2.0));
    assert!(app.session.waveform(&daw_engine::audio::cache_key(&path, stretched.audio)).is_some());
    assert_eq!((app.revision, app.undo.len(), app.session.song_updates), (revision + 1, undo + 1, updates + 2));
    let _ = app.update(list::Message::Begin { id: clip.id, edge: Some(list::Edge::Start), pick: timeline::Pick::Replace }.into());
    let _ = app.update(list::Message::Drag { ticks: 960.0, tracks: 0, bypass: true }.into());
    let _ = app.update(Message::Action(Action::Undo));
    let _ = app.update(list::Message::End.into());
    assert_eq!(app.project.playlist.clips[0], clip);
    assert!(app.playlist.drag_preview.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn audio_edits_scale_trim_offsets_and_undo_together() {
    let dir = std::env::temp_dir().join(format!("daw-edits-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let wav = dir.join("clip.wav");
    write_wav(&wav, 4800);
    let mut app = app();
    app.import_audio(&wav, 960).unwrap();
    let clip = app.project.playlist.clips[0].id;
    app.project.playlist.clips[0].offset = 20;
    app.project.playlist.clips[0].length = 100;
    app.playlist.selected = vec![clip];
    let _ = app.update(list::Message::AudioStretch(2.0).into());
    let stretched = &app.project.playlist.clips[0];
    assert_eq!((stretched.start, stretched.length, stretched.offset, stretched.audio.stretch), (960, 200, 40, 2.0));
    let _ = app.update(list::Message::Reverse.into());
    assert!(app.project.playlist.clips[0].audio.reverse);
    let _ = app.update(list::Message::AudioPitch(12.0).into());
    let _ = app.update(list::Message::AudioPitchDone.into());
    app.project.grid = Grid::Off;
    let _ = app.update(list::Message::Split(clip, 1060.0).into());
    let [left, right] = &app.project.playlist.clips[..] else { panic!("split clips") };
    assert_eq!(left.audio, right.audio);
    assert_eq!((left.length, right.offset, right.length), (100, 140, 100));
    for _ in 0..4 { let _ = app.update(Message::Action(Action::Undo)); }
    let restored = &app.project.playlist.clips[0];
    assert_eq!((restored.length, restored.offset, restored.audio), (100, 20, daw_model::AudioEdit::default()));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cloning_and_making_unique_are_independent_undo_steps() {
    let mut app = app();
    focus(&mut app, Panel::Playlist);
    let pattern = app.selected_pattern;
    let channel = app.project.channels[0].id;
    app.project.pattern_mut(pattern).unwrap().toggle_step(channel, 0);
    let first = app.project.add_clip(0, 0, ClipSource::Pattern(pattern));
    app.project.add_clip(1, 3840, ClipSource::Pattern(pattern));
    app.playlist.selected = vec![first];
    let _ = app.update(press(Code::KeyU, char_key("u"), Modifiers::COMMAND));
    let ClipSource::Pattern(unique) = app.project.playlist.clips[0].source else { panic!("unique pattern") };
    assert_ne!(unique, pattern);
    assert_eq!(app.project.playlist.clips[1].source, ClipSource::Pattern(pattern));
    let _ = app.update(Message::ClonePattern(unique));
    let clone = app.selected_pattern;
    assert_ne!(clone, unique);
    app.project.pattern_mut(clone).unwrap().notes_mut(channel)[0].key = 72;
    assert_eq!(app.project.pattern(unique).unwrap().notes(channel)[0].key, 60);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.patterns.len(), 2);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.patterns.len(), 1);
    assert_eq!(app.project.playlist.clips[0].source, ClipSource::Pattern(pattern));
}

#[test]
fn consolidation_bakes_insert_gain_and_leaves_master_processing_live() {
    let dir = std::env::temp_dir().join(format!("daw-consolidate-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let mut app = app();
    app.path = Some(dir.join("song.dawproj"));
    app.project.bpm = 120.0;
    let channel = app.project.channels[0].id;
    let pattern = app.selected_pattern;
    app.project.pattern_mut(pattern).unwrap().toggle_step(channel, 0);
    let source = app.project.add_clip(0, 960, ClipSource::Pattern(pattern));
    app.playlist.selected = vec![source];
    app.project.mixer.inserts[0].volume = 0.5;
    app.project.mixer.inserts[1].volume = 0.4;
    let master_volume = app.project.add_automation("master volume", Target::InsertVolume(daw_model::MASTER), 0.3);
    app.project.add_clip(1, 0, ClipSource::Automation(master_volume));
    app.refresh();
    let end = app.project.playlist.clips[0].end();
    let before = dir.join("before.wav");
    app.session.export(&app.project, &before, crate::render::RenderOptions { depth: BitDepth::Float32, range: Some((960, end)), tail_seconds: 0.0 }, &[]).unwrap();
    app.consolidate_selection().unwrap();
    wait_renders(&mut app);
    assert!(app.project.playlist.clips[0].muted);
    let audio = app.project.channels.last().unwrap();
    assert_eq!((audio.volume, audio.pan, audio.insert), (1.0, 0.0, daw_model::MASTER));
    assert_eq!(app.project.mixer.inserts[0].volume, 0.5);
    let after = dir.join("after.wav");
    app.session.export(&app.project, &after, crate::render::RenderOptions { depth: BitDepth::Float32, range: Some((960, end)), tail_seconds: 0.0 }, &[]).unwrap();
    let before = daw_engine::synth::Sample::load(before.to_str().unwrap()).unwrap();
    let after = daw_engine::synth::Sample::load(after.to_str().unwrap()).unwrap();
    assert_eq!(before.left.len(), after.left.len());
    assert!(before.left.iter().any(|s| s.abs() > 0.001));
    let error = before.left[128..before.left.len() - 128].iter().zip(&after.left[128..after.left.len() - 128])
        .map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(error < 0.0001, "consolidated output error: {error}");
    let _ = app.update(Message::Action(Action::Undo));
    assert!(!app.project.playlist.clips[0].muted);
    assert_eq!(app.project.playlist.clips.len(), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn plugin_only_edits_trigger_autosave_with_current_state_during_playback() {
    let mut app = app();
    app.backup_key = format!("plugin-test-{}", crate::project_files::stamp());
    let folder = crate::project_files::backups_dir().join(&app.backup_key);
    let instance = app.project.add_plugin(daw_model::PluginRef {
        format: daw_model::PluginFormat::Vst3, id: "test".into(), path: String::new(), name: "test".into(), vendor: String::new(),
    });
    app.session.test_controller(instance, Box::new(TestPlugin(0.0, false)));
    app.playing = true;
    let revision = app.revision;
    let _ = app.update(crate::panels::parameters::Message::Set(instance, 0, 0.25).into());
    assert_eq!(app.revision, revision + 1);
    app.autosave();
    assert!(app.saving.autosaving());
    wait_saves(&mut app);
    assert_eq!(app.autosaved_revision, revision + 1);
    assert!(app.dirty);
    let backup = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
    assert_eq!(crate::project_files::load(&backup).unwrap().plugin(instance).unwrap().state, 0.25_f32.to_le_bytes());

    let _ = app.update(crate::panels::parameters::Message::Set(instance, 0, 0.75).into());
    app.config.autosave_minutes = 1;
    app.last_autosave = Instant::now() - Duration::from_secs(61);
    app.tick();
    assert!(app.saving.autosaving());
    assert_eq!(app.autosaved_revision, revision + 1);
    wait_saves(&mut app);
    assert_eq!(app.autosaved_revision, revision + 2);
    let mut backups: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|p| p.unwrap().path()).collect();
    backups.sort();
    assert_eq!(backups.len(), 2);
    assert_eq!(crate::project_files::load(backups.last().unwrap()).unwrap().plugin(instance).unwrap().state, 0.75_f32.to_le_bytes());
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn background_saves_keep_newer_edits_dirty_and_ignore_results_for_replaced_projects() {
    let dir = std::env::temp_dir().join(format!("daw-save-races-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("song.dawproj");
    let mut app = app();
    let _ = app.update(Message::NewPattern);
    let _ = app.update(Message::SavedAs(Some(path.clone())));
    assert!(app.dirty);
    let _ = app.update(Message::NewPattern);
    wait_saves(&mut app);
    assert!(app.dirty);
    assert_eq!(app.project.patterns.len(), 3);
    assert_eq!(crate::project_files::load(&path).unwrap().patterns.len(), 2);
    app.save();
    let _ = app.update(Message::NewPattern);
    app.save();
    app.save();
    assert_eq!(wait_saves(&mut app), 2);
    assert!(!app.dirty);
    assert_eq!(crate::project_files::load(&path).unwrap().patterns.len(), 4);

    let _ = app.update(Message::NewPattern);
    app.save();
    app.new_project();
    let current = app.project.clone();
    wait_saves(&mut app);
    assert_eq!(app.project, current);
    assert!(app.path.is_none() && !app.dirty);
    assert_eq!(crate::project_files::load(&path).unwrap().patterns.len(), 5);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn closing_a_clean_project_waits_for_an_in_progress_save_as() {
    let dir = std::env::temp_dir().join(format!("daw-clean-save-close-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("clean.dawproj");
    let mut app = app();
    let _ = app.update(Message::SavedAs(Some(path.clone())));
    assert!(!app.dirty);
    let _ = app.update(Message::CloseRequested);
    assert_eq!(app.pending, Some(Pending::Close));
    wait_saves(&mut app);
    assert!(app.pending.is_none() && !app.dirty);
    assert_eq!(crate::project_files::load(&path).unwrap().name, "clean");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn older_save_results_do_not_interrupt_a_newer_save_before_close() {
    for missing_audio in [false, true] {
        let dir = std::env::temp_dir().join(format!("daw-save-order-{}", crate::project_files::stamp()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("song.dawproj");
        let mut app = app();
        app.path = Some(path.clone());
        let _ = app.update(Message::NewPattern);
        if missing_audio {
            app.project.add_channel("missing", daw_model::Source::Audio { path: dir.join("missing.wav").to_string_lossy().into_owned() });
            app.mark_edited();
        }
        app.save();
        if missing_audio { app.project.channels.pop(); }
        let _ = app.update(Message::NewPattern);
        app.save();
        let _ = app.update(Message::CloseRequested);
        let first = app.saving.wait().unwrap();
        let _ = app.save_finished(first);
        assert_eq!(app.pending, Some(Pending::Close));
        assert!(app.dirty);
        assert_eq!(wait_saves(&mut app), 1);
        assert!(app.pending.is_none() && !app.dirty);
        assert_eq!(crate::project_files::load(&path).unwrap().patterns.len(), 3);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn an_older_save_does_not_dismiss_the_unsaved_changes_prompt() {
    let dir = std::env::temp_dir().join(format!("daw-save-prompt-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let mut app = app();
    app.path = Some(dir.join("song.dawproj"));
    let _ = app.update(Message::NewPattern);
    app.save();
    let _ = app.update(Message::NewPattern);
    let _ = app.update(Message::CloseRequested);
    wait_saves(&mut app);
    assert_eq!(app.pending, Some(Pending::Close));
    assert!(app.dirty);
    let _ = app.update(Message::SaveChoice(SaveChoice::Cancel));
    assert!(app.pending.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn background_packaging_embeds_audio_and_keeps_unsaved_changes() {
    let dir = std::env::temp_dir().join(format!("daw-background-pack-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let wav = dir.join("clip.wav");
    write_wav(&wav, 4800);
    let mut app = app();
    app.import_audio(&wav, 0).unwrap();
    let _ = app.update(Message::PackPicked(Some(dir.join("package"))));
    wait_saves(&mut app);
    assert!(app.dirty && app.path.is_none());
    assert!(app.status.contains("packaged"));
    std::fs::remove_file(&wav).unwrap();
    let project = crate::project_files::load(&dir.join("package.dawzip")).unwrap();
    let daw_model::Source::Audio { path } = &project.channels.last().unwrap().source else { panic!("audio") };
    assert_eq!(daw_engine::synth::Sample::load(path).unwrap().left.len(), 4800);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn newer_edits_while_saving_before_close_keep_the_project_open() {
    let dir = std::env::temp_dir().join(format!("daw-save-close-race-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("song.dawproj");
    let mut app = app();
    app.path = Some(path.clone());
    let _ = app.update(Message::NewPattern);
    app.pending = Some(Pending::Close);
    let _ = app.update(Message::SaveChoice(SaveChoice::Save));
    assert_eq!(app.pending, Some(Pending::Close));
    let _ = app.update(Message::NewPattern);
    wait_saves(&mut app);
    assert!(app.pending.is_none() && app.dirty);
    assert_eq!(app.project.patterns.len(), 3);
    assert_eq!(crate::project_files::load(&path).unwrap().patterns.len(), 2);
    assert!(app.status.contains("newer changes remain unsaved"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn autosave_preserves_dirty_state_and_recovery_requires_save_as() {
    let dir = std::env::temp_dir().join(format!("daw-backup-audio-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let wav = dir.join("external.wav");
    write_wav(&wav, 4800);
    let mut app = app();
    app.import_audio(&wav, 0).unwrap();
    app.backup_key = format!("test-{}", crate::project_files::stamp());
    let folder = crate::project_files::backups_dir().join(&app.backup_key);
    app.project.name = "recovered song".into();
    app.dirty = true;
    app.playing = true;
    app.autosave();
    wait_saves(&mut app);
    assert!(app.dirty);
    assert_eq!(app.autosaved_revision, app.revision);
    let backup = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
    assert_eq!(crate::project_files::load(&backup).unwrap().name, "recovered song");
    std::fs::remove_file(wav).unwrap();
    let _ = app.proceed(Pending::Recover(backup));
    assert!(app.dirty);
    assert!(app.path.is_none());
    assert_eq!(app.project.name, "recovered song");
    assert!(app.session.preparation_error.is_none(), "{}", app.status);
    let _ = app.update(Message::SavedAs(Some(dir.join("recovered song.dawproj"))));
    wait_saves(&mut app);
    assert!(!app.dirty, "{}", app.status);
    std::fs::remove_dir_all(folder).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn midi_note_held_across_multiple_loops_fills_one_loop() {
    let mut app = app();
    let pattern = app.selected_pattern;
    let bar = app.project.pattern(pattern).unwrap().length;
    app.mode = PlayMode::Pattern(pattern);
    app.midi.recording = true;
    app.midi_packet(midi_packet(&app, 240.0, 1.0));
    let mut off = midi_packet(&app, 480.0, 0.0);
    off.elapsed = (bar * 3 + 480) as f64;
    app.midi_packet(off);
    let notes = app.project.pattern(pattern).unwrap().notes(app.project.channels[0].id);
    assert_eq!(notes.len(), 2);
    assert_eq!(notes.iter().map(|n| n.length).sum::<u64>(), bar);
    assert!(notes.iter().all(|n| n.end() <= bar));
}

#[test]
fn opening_missing_audio_keeps_the_error_visible() {
    let dir = std::env::temp_dir().join(format!("daw-missing-audio-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("missing.dawproj");
    let mut project = Project::new();
    let channel = project.add_channel("missing", daw_model::Source::Audio { path: dir.join("missing.wav").to_string_lossy().into_owned() });
    project.add_clip(0, 0, ClipSource::Audio(channel));
    // Legacy projects can still reference missing external files.
    std::fs::write(&path, project.to_ron().unwrap()).unwrap();
    let mut app = app();
    app.open(path);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while app.session.audio_progress().is_some() {
        let _ = app.update(Message::Tick);
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(app.status.contains("audio preparation failed"));
    assert!(app.status.contains("missing.wav"));
    assert!(app.session.preparation_error.is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_portable_project_renders_identically_after_removing_the_source_folder() {
    let dir = std::env::temp_dir().join(format!("daw-portable-render-{}", crate::project_files::stamp()));
    let source = dir.join("source");
    std::fs::create_dir_all(&source).unwrap();
    let wav = source.join("clip.wav");
    write_wav(&wav, 24_000);
    let mut app = app();
    app.import_audio(&wav, 0).unwrap();
    app.project.playlist.clips[0].audio = daw_model::AudioEdit { stretch: 2.0, semitones: 7.0, reverse: true };
    app.project.playlist.clips[0].length *= 2;
    app.refresh();
    let end = app.project.song_length();
    let before = dir.join("before.wav");
    app.session.export(&app.project, &before, crate::render::RenderOptions { depth: BitDepth::Float32, range: Some((0, end)), tail_seconds: 0.0 }, &[]).unwrap();
    let saved = dir.join("song.dawproj");
    let _ = app.update(Message::SavedAs(Some(saved.clone())));
    wait_saves(&mut app);
    assert!(!app.dirty, "{}", app.status);
    std::fs::remove_dir_all(&source).unwrap();
    let moved = dir.join("relocated");
    std::fs::create_dir(&moved).unwrap();
    let relocated = moved.join("song.dawproj");
    std::fs::rename(&saved, &relocated).unwrap();
    app.open(relocated.clone());
    assert_eq!(app.path, Some(relocated.clone()));
    assert!(app.session.preparation_error.is_none());
    let after = dir.join("after.wav");
    app.session.export(&app.project, &after, crate::render::RenderOptions { depth: BitDepth::Float32, range: Some((0, end)), tail_seconds: 0.0 }, &[]).unwrap();
    let before = daw_engine::synth::Sample::load(before.to_str().unwrap()).unwrap();
    let after = daw_engine::synth::Sample::load(after.to_str().unwrap()).unwrap();
    assert!(before.left.iter().any(|s| s.abs() > 0.01));
    assert_eq!(before.left, after.left);
    assert_eq!(before.right, after.right);
    // Editing and saving the moved project keeps it self-contained.
    let _ = app.update(Message::NewPattern);
    let _ = app.update(Message::Action(Action::Save));
    wait_saves(&mut app);
    assert!(!app.dirty, "{}", app.status);
    let loaded = crate::project_files::load(&relocated).unwrap();
    assert_eq!(loaded.patterns.len(), 2);
    assert_eq!(loaded.playlist.clips[0].audio, app.project.playlist.clips[0].audio);
    std::fs::remove_dir_all(dir).unwrap();
}

fn test_plugin(app: &mut App) -> daw_model::InstanceId {
    let id = app.project.add_plugin(daw_model::PluginRef {
        format: daw_model::PluginFormat::Vst3, id: "test".into(), path: String::new(), name: "test".into(), vendor: String::new(),
    });
    app.session.test_controller(id, Box::new(TestPlugin(0.0, false)));
    id
}

#[test]
fn plugin_slider_drag_restores_settings_and_groups_recording_in_one_undo() {
    let mut app = app();
    let id = test_plugin(&mut app);
    let _ = app.update(crate::panels::parameters::Message::Set(id, 0, 0.0).into());
    assert!(!app.dirty);
    assert!(app.undo.is_empty());
    app.bind_mode = true;
    app.record = true;
    app.playing = true;
    for value in [0.2, 0.4, 0.8] {
        let _ = app.update(crate::panels::parameters::Message::Set(id, 0, value).into());
    }
    let _ = app.update(Message::EndEdit);
    assert_eq!(app.undo.len(), 1);
    assert_eq!(app.session.param_value(id, 0), 0.8);
    assert!(app.project.automation_for(Target::Plugin { instance: id, param: 0 }).is_some());
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.session.param_value(id, 0), 0.0);
    assert!(app.project.automation_for(Target::Plugin { instance: id, param: 0 }).is_none());
    let _ = app.update(Message::Action(Action::Redo));
    assert_eq!(app.session.param_value(id, 0), 0.8);
    assert_eq!(app.project.plugin(id).unwrap().state, 0.8_f32.to_le_bytes());
    let _ = app.update(crate::panels::parameters::Message::Set(id, 0, 0.6).into());
    let _ = app.update(Message::EndEdit);
    assert_eq!(app.undo.len(), 2);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.session.param_value(id, 0), 0.8);
}

#[test]
fn native_plugin_gestures_capture_previous_values_before_polling() {
    use daw_plugins::Touch;
    let mut app = app();
    let id = test_plugin(&mut app);
    app.plugin_touch(id, Touch::Begin(0));
    app.plugin_touch(id, Touch::Value { param: 0, value: 0.0 });
    app.plugin_touch(id, Touch::End(0));
    assert!(!app.dirty);
    assert!(app.undo.is_empty());
    // Both gestures have already reached the plugin before the UI polls them.
    app.session.set_plugin_param(id, 0, 0.9);
    app.bind_mode = true;
    for value in [0.4, 0.9] {
        app.plugin_touch(id, Touch::Begin(0));
        app.plugin_touch(id, Touch::Value { param: 0, value });
        app.plugin_touch(id, Touch::End(0));
    }
    assert_eq!(app.undo.len(), 2);
    for value in [0.4, 0.0] {
        let _ = app.update(Message::Action(Action::Undo));
        assert_eq!(app.session.param_value(id, 0), value);
    }
    for value in [0.4, 0.9] {
        let _ = app.update(Message::Action(Action::Redo));
        assert_eq!(app.session.param_value(id, 0), value);
    }
    // Value-only editors also coalesce edits until their gesture is finished.
    app.session.set_plugin_param(id, 0, 0.3);
    app.plugin_touch(id, Touch::Value { param: 0, value: 0.5 });
    app.plugin_touch(id, Touch::Value { param: 0, value: 0.3 });
    app.finish_plugin_edits();
    assert_eq!(app.undo.len(), 3);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.session.param_value(id, 0), 0.9);
}

#[test]
fn precise_audio_values_commit_once_and_reset_without_spurious_undo() {
    use list::AudioField;
    let mut app = app();
    let dir = std::env::temp_dir().join(format!("daw-precise-{}", crate::project_files::stamp()));
    app.path = Some(dir.join("song.dawproj"));
    let path = app.place_take(daw_engine::input::Take { start: 0.0, channels: 2, sample_rate: 48_000, samples: vec![0.25; 96_000] }).unwrap().unwrap();
    let clip = app.project.playlist.clips.last().unwrap().id;
    app.playlist.selected = vec![clip];
    app.undo.clear();
    app.dirty = false;
    let updates = app.session.song_updates;
    for (field, value) in [(AudioField::Pitch, "-3"), (AudioField::Cents, "-25.5")] {
        let _ = app.update(list::Message::AudioText(field, value.into()).into());
    }
    assert!(!app.dirty);
    assert_eq!(app.session.song_updates, updates);
    let _ = app.update(list::Message::AudioApply(AudioField::Pitch).into());
    assert_eq!(app.project.playlist.clips.last().unwrap().audio.semitones, -3.255);
    assert_eq!(app.undo.len(), 1);
    let old = app.project.playlist.clips.last().unwrap().clone();
    let _ = app.update(list::Message::AudioText(AudioField::Stretch, "1.333333333".into()).into());
    let _ = app.update(list::Message::AudioApply(AudioField::Stretch).into());
    let now = app.project.playlist.clips.last().unwrap();
    assert_eq!(now.audio.stretch, 1.333333333);
    assert_eq!(now.length, (old.length as f64 * 1.333333333).round() as Ticks);
    assert_eq!(app.undo.len(), 2);
    let _ = app.update(list::Message::AudioText(AudioField::Stretch, "NaN".into()).into());
    let _ = app.update(list::Message::AudioApply(AudioField::Stretch).into());
    assert_eq!(app.undo.len(), 2);
    assert!(app.status.contains("between"));
    let _ = app.update(list::Message::AudioReset(AudioField::Cents).into());
    assert_eq!(app.project.playlist.clips.last().unwrap().audio.semitones, -3.0);
    let _ = app.update(list::Message::AudioReset(AudioField::Pitch).into());
    let _ = app.update(list::Message::AudioReset(AudioField::Stretch).into());
    assert_eq!(app.project.playlist.clips.last().unwrap().audio, daw_model::AudioEdit::default());
    let undos = app.undo.len();
    let _ = app.update(list::Message::AudioReset(AudioField::Stretch).into());
    let _ = app.update(list::Message::AudioReset(AudioField::Pitch).into());
    assert_eq!(app.undo.len(), undos);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.playlist.clips.last().unwrap().audio.stretch, 1.333333333);
    assert!(path.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn render_tails_are_adjustable_portable_and_extend_consolidated_clips() {
    use crate::panels::settings::{Message, Tail};
    let mut app = app();
    let dir = std::env::temp_dir().join(format!("daw-tails-{}", crate::project_files::stamp()));
    std::fs::create_dir_all(&dir).unwrap();
    app.path = Some(dir.join("song.dawproj"));
    let channel = app.selected_channel.unwrap();
    let pattern = app.selected_pattern;
    let _ = app.update(roll::Message::Add { start: 3600, key: 60 }.into());
    let id = app.project.add_clip(0, 0, ClipSource::Pattern(pattern));
    let end = app.project.playlist.clips.last().unwrap().end();
    app.playlist.selected = vec![id];
    let _ = app.update(Message::TailText(Tail::Consolidation, "0.75".into()).into());
    let _ = app.update(Message::TailDone(Tail::Consolidation).into());
    let _ = app.update(Message::TailText(Tail::Export, "1.25".into()).into());
    let _ = app.update(Message::TailDone(Tail::Export).into());
    crate::project_files::save(app.path.as_ref().unwrap(), &app.project).unwrap();
    assert_eq!(crate::project_files::load(app.path.as_ref().unwrap()).unwrap().render, app.project.render);
    let _ = app.update(list::Message::Consolidate.into());
    wait_renders(&mut app);
    let clip = app.project.playlist.clips.last().unwrap();
    assert_eq!(clip.length, end + daw_model::time::seconds_to_ticks(0.75, app.project.bpm).round() as Ticks);
    let ClipSource::Audio(audio) = clip.source else { panic!("consolidated audio") };
    let daw_model::Source::Audio { path } = &app.project.channel(audio).unwrap().source else { panic!("audio file") };
    let sample = daw_engine::synth::Sample::load(path).unwrap();
    let nominal_frames = (daw_model::time::ticks_to_seconds(end as f64, app.project.bpm) * app.session.sample_rate()).round() as usize;
    assert_eq!(sample.left.len(), nominal_frames + (0.75 * app.session.sample_rate()).round() as usize);
    assert!(sample.left[nominal_frames..].iter().any(|s| s.abs() > 0.0001), "synth release was cut off");
    assert!(app.project.channel(channel).is_some());
    let options = crate::render::RenderOptions { depth: BitDepth::Float32, range: Some((100, 200)), tail_seconds: 1.25 };
    let (_, frames) = options.timing(&app.project, 48_000.0).unwrap();
    assert_eq!(frames, ((daw_model::time::ticks_to_seconds(100.0, app.project.bpm) + 1.25) * 48_000.0).round() as usize);
    assert!(crate::render::RenderOptions { tail_seconds: f64::NAN, ..options }.timing(&app.project, 48_000.0).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn background_export_keeps_playback_and_uses_the_requested_snapshot() {
    let dir = std::env::temp_dir().join(format!("daw-export-job-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let mut app = app();
    let channel = app.project.channels[0].id;
    let pattern = app.selected_pattern;
    app.project.pattern_mut(pattern).unwrap().toggle_step(channel, 0);
    app.project.add_clip(0, 0, ClipSource::Pattern(pattern));
    app.playing = true;
    let path = dir.join("snapshot.wav");
    let _ = app.update(Message::Exported(Some(path.clone())));
    assert!(app.rendering.busy());
    assert!(!path.exists(), "publish only when the UI accepts the result");
    assert!(app.playing);
    let _ = app.update(crate::panels::channel_rack::Message::Volume(channel, 0.0).into());
    wait_renders(&mut app);
    assert!(app.playing);
    assert!(app.status.starts_with("exported"), "{}", app.status);
    let sample = daw_engine::synth::Sample::load(path.to_str().unwrap()).unwrap();
    assert!(sample.left.iter().any(|s| s.abs() > 0.001), "render must use the volume from the snapshot");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cancelled_failed_and_obsolete_exports_preserve_existing_files() {
    let dir = std::env::temp_dir().join(format!("daw-export-cleanup-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let mut app = app();
    let path = dir.join("keep.wav");
    let original = b"existing file";
    std::fs::write(&path, original).unwrap();
    let _ = app.update(Message::Exported(Some(path.clone())));
    let _ = app.update(Message::CancelRender);
    wait_renders(&mut app);
    assert!(app.status.contains("cancelled"));
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

    app.project.add_channel("missing", daw_model::Source::Audio { path: dir.join("missing.wav").to_string_lossy().into_owned() });
    let _ = app.update(Message::Exported(Some(path.clone())));
    wait_renders(&mut app);
    assert!(app.status.contains("failed"), "{}", app.status);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

    app.project = Project::new();
    let _ = app.update(Message::Exported(Some(path.clone())));
    app.rendering.new_project();
    wait_renders(&mut app);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pending_consolidation_creates_no_undo_and_rejects_changed_projects() {
    let dir = std::env::temp_dir().join(format!("daw-consolidate-job-{}", crate::project_files::stamp()));
    std::fs::create_dir(&dir).unwrap();
    let mut app = app();
    app.path = Some(dir.join("song.dawproj"));
    let pattern = app.selected_pattern;
    let source = app.project.add_clip(0, 0, ClipSource::Pattern(pattern));
    app.playlist.selected = vec![source];
    let undo = app.undo.len();
    app.consolidate_selection().unwrap();
    assert_eq!(app.undo.len(), undo);
    assert!(!app.project.playlist.clips[0].muted);
    let _ = app.update(Message::CancelRender);
    wait_renders(&mut app);
    assert_eq!(app.undo.len(), undo);
    assert_eq!(app.project.playlist.clips.len(), 1);
    assert_eq!(std::fs::read_dir(dir.join("recordings")).unwrap().count(), 0);

    app.consolidate_selection().unwrap();
    app.mark_edited();
    wait_renders(&mut app);
    assert!(app.status.contains("project changed"), "{}", app.status);
    assert_eq!(app.undo.len(), undo);
    assert!(!app.project.playlist.clips[0].muted);
    assert_eq!(std::fs::read_dir(dir.join("recordings")).unwrap().count(), 0);

    app.consolidate_selection().unwrap();
    wait_renders(&mut app);
    assert_eq!(app.undo.len(), undo + 1);
    assert!(app.project.playlist.clips[0].muted);
    wait_audio(&mut app);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn recoloring_a_channel_is_one_undo_step() {
    let mut app = app();
    let id = app.project.channels[0].id;
    let before = app.project.channel_color(id);
    let _ = app.update(crate::panels::channel_rack::Message::Color(id, 0x5AA2E0).into());
    assert_eq!(app.project.channel_color(id), 0x5AA2E0);
    assert!(app.dirty);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.channel_color(id), before);
}

#[test]
fn fit_song_shows_the_whole_song_in_the_playlist() {
    let mut app = app();
    app.window = crate::input::Size::new(1400.0, 860.0);
    let pattern = app.selected_pattern;
    let bar = app.project.signature.ticks_per_bar();
    app.project.add_clip(0, 7 * bar, ClipSource::Pattern(pattern));
    let _ = app.update(list::Message::FitSong.into());
    let width = app.panel_width(Panel::Playlist).unwrap();
    let end = app.playlist.time.x((app.project.song_length() + bar) as f64);
    assert!(end > 0.0 && end <= width, "song end at {end} of {width}");
    assert!(end > width * 0.8, "song should fill most of the playlist: {end} of {width}");
}

#[test]
fn narrow_windows_show_one_tile_and_switch_with_tabs() {
    let mut app = app();
    *app.layout_mut() = daw_model::layout::Layout::single(Panel::Playlist);
    let right = app.layout_mut().split(Axis::Horizontal, Panel::Mixer);
    let left = app.layout().leaves()[0];
    app.window = Size::new(800.0, 600.0);
    assert!(app.compact());
    assert_eq!(app.tile_rects(), vec![(right, app.tile_area())], "only the focused tile shows");
    assert!(app.split_handles().is_empty());
    let _ = app.update(Message::FocusTile(left));
    assert_eq!(app.layout().focused, left);
    assert_eq!(app.panel_width(Panel::Playlist), Some(800.0 - 2.0 * view::GUTTER), "the tile keeps a gutter from the window edges");
    assert_eq!(app.panel_width(Panel::Mixer), None, "hidden tiles have no width");
    app.window = Size::new(1400.0, 860.0);
    assert!(!app.compact());
    assert_eq!(app.tile_rects().len(), 2);
}

#[test]
fn dragged_plugins_land_on_the_zone_under_the_cursor() {
    use crate::panels::browser::{self, DropZone, Place};
    let mut app = app();
    let plugin = |name: &str, kind| daw_plugins::PluginInfo {
        plugin: daw_model::PluginRef { format: daw_model::PluginFormat::Vst3, id: name.into(), path: String::new(), name: name.into(), vendor: "test".into() },
        kind,
        category: String::new(),
    };
    app.catalog.plugins = vec![plugin("verb", daw_plugins::PluginKind::Effect), plugin("keys", daw_plugins::PluginKind::Instrument)];
    let channel = app.project.channels[0].id;
    let routed = app.project.channels[0].insert;
    let master = daw_model::MASTER;
    let hold = |app: &mut App, plugin: usize, zones: &[DropZone]| {
        let _ = app.update(Message::MouseMoved(Point::new(10.0, 10.0)));
        let _ = app.update(browser::Message::Grab(plugin).into());
        let _ = app.update(Message::MouseMoved(Point::new(300.0, 300.0)));
        // The zones under the pointer, outermost first, as hit testing reports them.
        let _ = app.update(browser::Message::Over(zones.to_vec()).into());
    };

    hold(&mut app, 0, &[DropZone::Rack, DropZone::Channel(channel)]);
    assert_eq!(browser::drop_target(&app), Some((DropZone::Channel(channel), Place::Effect(routed))), "an effect goes on the channel's insert");
    let _ = app.update(browser::Message::Over(vec![DropZone::Rack]).into());
    assert_eq!(browser::drop_target(&app), None, "the rack takes no effects");
    let _ = app.update(Message::MouseReleased);
    assert!(app.browser.drag.is_none());
    assert!(app.status.starts_with("drop verb on"), "{}", app.status);
    assert!(app.undo.is_empty(), "a drop on nothing changes nothing");

    hold(&mut app, 1, &[DropZone::Insert(master)]);
    assert_eq!(browser::drop_target(&app), Some((DropZone::Insert(master), Place::Channel(Some(master)))));
    hold(&mut app, 1, &[DropZone::Rack, DropZone::Channel(channel)]);
    assert_eq!(browser::drop_target(&app), Some((DropZone::Channel(channel), Place::Channel(None))));

    // A press without movement is a click and is never a drop.
    let _ = app.update(browser::Message::Grab(0).into());
    let _ = app.update(browser::Message::Over(vec![DropZone::Insert(master)]).into());
    assert_eq!(browser::drop_target(&app), None);
}

#[test]
fn undo_and_redo_say_what_they_changed() {
    let mut app = app();
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.status, "nothing to undo");
    let _ = app.update(channel_rack::Message::AddSynth.into());
    let name = app.project.channels.last().unwrap().name.clone();
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.status, format!("undo: added channel {name}"));
    let _ = app.update(Message::Action(Action::Redo));
    assert_eq!(app.status, format!("redo: added channel {name}"));
    let id = app.project.channels[0].id;
    let _ = app.update(channel_rack::Message::Color(id, 0x123456).into());
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.status, format!("undo: changed channel {}", app.project.channels[0].name));
}

#[test]
fn status_messages_show_as_toasts_and_errors_stay() {
    let mut app = app();
    app.set_status("saved");
    let toast = app.toast.clone().unwrap();
    assert!(!toast.error);
    assert_eq!(toast.opacity(), 1.0);
    app.set_status("could not save project.dawproj: denied");
    assert!(app.toast.as_ref().unwrap().error, "failures stay until dismissed");
    let _ = app.update(Message::DismissToast);
    assert!(app.toast.is_none());
    assert_eq!(app.status, "could not save project.dawproj: denied", "the status text itself is kept");
}

#[test]
fn command_palette_finds_and_runs_commands() {
    let mut app = app();
    *app.layout_mut() = daw_model::layout::Layout::single(Panel::Playlist);
    let _ = app.update(Message::Action(Action::Palette));
    assert!(app.palette.is_some());
    let first = crate::palette::matches(&app, "");
    assert_eq!(first[0].label, "new project", "everyday commands come first");
    let _ = app.update(crate::palette::Message::Query("show mix".into()).into());
    let _ = app.update(crate::palette::Message::Submit.into());
    assert!(app.palette.is_none());
    assert!(app.panel_visible(Panel::Mixer));
    let _ = app.update(Message::Action(Action::Palette));
    let _ = app.update(press(Code::Escape, Key::Named(keyboard::key::Named::Escape), Modifiers::empty()));
    assert!(app.palette.is_none(), "Escape closes the palette instead of stopping playback");
}

#[test]
fn painting_velocities_is_one_undo_step() {
    let mut app = app();
    for start in [0, 480] {
        let _ = app.update(roll::Message::Add { start, key: 60 }.into());
        let _ = app.update(roll::Message::End.into());
    }
    let velocities = |app: &App| -> Vec<f32> {
        app.project.pattern(app.selected_pattern).unwrap().notes(app.selected_channel.unwrap()).iter().map(|n| n.velocity).collect()
    };
    let before = velocities(&app);
    let _ = app.update(roll::Message::PaintVelocity { from: None, tick: 10.0, value: 0.25 }.into());
    let _ = app.update(roll::Message::PaintVelocity { from: None, tick: 490.0, value: 0.5 }.into());
    let _ = app.update(Message::EndEdit);
    assert_eq!(velocities(&app), vec![0.25, 0.5]);
    assert_eq!(app.status, "velocity 50%");
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(velocities(&app), before, "one undo restores the whole stroke");
}

fn roll_notes(app: &App) -> Vec<daw_model::Note> {
    app.project.pattern(app.selected_pattern).unwrap().notes(app.selected_channel.unwrap()).to_vec()
}

#[test]
fn piano_roll_left_edge_resize_keeps_the_end() {
    let mut app = app();
    app.project.grid = Grid::Division(16);
    let _ = app.update(roll::Message::Add { start: 480, key: 60 }.into());
    let _ = app.update(roll::Message::End.into());
    let end = roll_notes(&app)[0].end();
    let _ = app.update(roll::Message::Begin { index: 0, edge: Some(timeline::Edge::Start), pick: timeline::Pick::Replace }.into());
    let _ = app.update(roll::Message::Drag { ticks: -240.0, keys: 3, bypass: false }.into());
    let _ = app.update(roll::Message::End.into());
    let note = roll_notes(&app)[0];
    assert_eq!((note.start, note.end(), note.key), (240, end, 60));
    // The start stops one grid step before the end.
    let _ = app.update(roll::Message::Begin { index: 0, edge: Some(timeline::Edge::Start), pick: timeline::Pick::Replace }.into());
    let _ = app.update(roll::Message::Drag { ticks: 5000.0, keys: 0, bypass: false }.into());
    let _ = app.update(roll::Message::End.into());
    let note = roll_notes(&app)[0];
    assert_eq!((note.end(), note.length), (end, 240));
}

#[test]
fn piano_roll_shift_drag_copies_notes_in_one_undo_step() {
    let mut app = app();
    app.project.grid = Grid::Division(16);
    let _ = app.update(roll::Message::Add { start: 0, key: 60 }.into());
    let _ = app.update(roll::Message::End.into());
    let undo = app.undo.len();
    // A press without a move copies nothing.
    let _ = app.update(roll::Message::Begin { index: 0, edge: None, pick: timeline::Pick::Duplicate }.into());
    let _ = app.update(roll::Message::Drag { ticks: 1.0, keys: 0, bypass: false }.into());
    let _ = app.update(roll::Message::End.into());
    assert_eq!(roll_notes(&app).len(), 1);
    assert_eq!(app.undo.len(), undo);

    let _ = app.update(roll::Message::Begin { index: 0, edge: None, pick: timeline::Pick::Duplicate }.into());
    let _ = app.update(roll::Message::Drag { ticks: 480.0, keys: 2, bypass: false }.into());
    let _ = app.update(roll::Message::Drag { ticks: 960.0, keys: 2, bypass: false }.into());
    let _ = app.update(roll::Message::End.into());
    let notes: Vec<_> = roll_notes(&app).iter().map(|n| (n.start, n.key)).collect();
    assert_eq!(notes, vec![(0, 60), (960, 62)]);
    assert_eq!(app.piano_roll.selected, vec![1], "the copy is selected");
    assert_eq!(app.undo.len(), undo + 1);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(roll_notes(&app).len(), 1);
}

#[test]
fn piano_keys_select_the_notes_at_their_pitches() {
    let mut app = app();
    for (start, key) in [(0, 60), (480, 62), (960, 64), (1440, 60)] {
        let _ = app.update(roll::Message::Add { start, key }.into());
        let _ = app.update(roll::Message::End.into());
    }
    let at = |app: &App| -> Vec<u8> {
        let notes = roll_notes(app);
        let mut keys: Vec<u8> = app.piano_roll.selected.iter().map(|&i| notes[i].key).collect();
        keys.sort_unstable();
        keys
    };
    let _ = app.update(roll::Message::Keys { from: 60, key: 60, additive: false, begin: true }.into());
    assert_eq!(at(&app), vec![60, 60]);
    // Dragging along the keys widens and narrows the range.
    let _ = app.update(roll::Message::Keys { from: 60, key: 63, additive: false, begin: false }.into());
    assert_eq!(at(&app), vec![60, 60, 62]);
    let _ = app.update(roll::Message::Keys { from: 60, key: 61, additive: false, begin: false }.into());
    assert_eq!(at(&app), vec![60, 60]);
    // An additive press keeps the selection from before it.
    let _ = app.update(roll::Message::Keys { from: 64, key: 64, additive: true, begin: true }.into());
    assert_eq!(at(&app), vec![60, 60, 64]);
    let _ = app.update(roll::Message::Keys { from: 50, key: 50, additive: false, begin: true }.into());
    assert!(app.piano_roll.selected.is_empty());
}

#[test]
fn playlist_shift_drag_copies_clips() {
    let mut app = app();
    let bar = app.project.signature.ticks_per_bar();
    let clip = app.project.add_clip(0, 0, ClipSource::Pattern(app.selected_pattern));
    let undo = app.undo.len();
    let _ = app.update(list::Message::Begin { id: clip, edge: None, pick: timeline::Pick::Duplicate }.into());
    let _ = app.update(list::Message::Drag { ticks: 0.0, tracks: 0, bypass: false }.into());
    let _ = app.update(list::Message::End.into());
    assert_eq!(app.project.playlist.clips.len(), 1, "a press without a move copies nothing");

    let _ = app.update(list::Message::Begin { id: clip, edge: None, pick: timeline::Pick::Duplicate }.into());
    let _ = app.update(list::Message::Drag { ticks: bar as f64, tracks: 4, bypass: false }.into());
    let _ = app.update(list::Message::End.into());
    let clips: Vec<_> = app.project.playlist.clips.iter().map(|c| (c.start, c.track)).collect();
    assert_eq!(clips, vec![(0, 0), (bar, 4)]);
    assert!(app.project.playlist.tracks.len() >= 5);
    assert_eq!(app.playlist.selected.len(), 1);
    assert_ne!(app.playlist.selected[0], clip, "the copy is selected");
    assert_eq!(app.undo.len(), undo + 1);
}

#[test]
fn solo_is_exclusive_unless_command_is_held() {
    use crate::panels::mixer::Message as Mix;
    let mut app = app();
    for _ in 0..2 { let _ = app.update(Mix::AddInsert.into()); }
    let ids: Vec<_> = app.project.mixer.inserts.iter().map(|i| i.id).collect();
    let soloed = |app: &App| app.project.mixer.inserts.iter().filter(|i| i.solo).map(|i| i.id).collect::<Vec<_>>();
    let _ = app.update(Mix::Solo { id: ids[1], exclusive: true }.into());
    assert_eq!(soloed(&app), vec![ids[1]]);
    let _ = app.update(Mix::Solo { id: ids[2], exclusive: false }.into());
    assert_eq!(soloed(&app), vec![ids[1], ids[2]]);
    // An exclusive click on one of several soloed inserts keeps only it.
    let _ = app.update(Mix::Solo { id: ids[2], exclusive: true }.into());
    assert_eq!(soloed(&app), vec![ids[2]]);
    // Again on the only soloed insert, it turns solo off.
    let _ = app.update(Mix::Solo { id: ids[2], exclusive: true }.into());
    assert!(soloed(&app).is_empty());
}

#[test]
fn piano_previews_hold_the_note_until_the_mouse_is_released() {
    let mut app = app();
    let held = |app: &App| app.piano_roll.sounding.map(|(_, key)| key);
    let _ = app.update(roll::Message::Keys { from: 60, key: 60, additive: false, begin: true }.into());
    assert_eq!(held(&app), Some(60));
    // Moving to another key releases the first and holds the new one.
    let _ = app.update(roll::Message::Keys { from: 60, key: 62, additive: false, begin: false }.into());
    assert_eq!(held(&app), Some(62));
    let _ = app.update(roll::Message::KeysReleased.into());
    assert_eq!(held(&app), None);

    // A placed or grabbed note sounds until the drag ends.
    let _ = app.update(roll::Message::Add { start: 0, key: 64 }.into());
    assert_eq!(held(&app), Some(64));
    let _ = app.update(roll::Message::End.into());
    assert_eq!(held(&app), None);
    let _ = app.update(roll::Message::Begin { index: 0, edge: None, pick: timeline::Pick::Replace }.into());
    assert_eq!(held(&app), Some(64));
    let _ = app.update(roll::Message::End.into());
    assert_eq!(held(&app), None);
}

#[test]
fn dragging_a_note_up_and_down_previews_its_new_pitch() {
    let mut app = app();
    let held = |app: &App| app.piano_roll.sounding.map(|(_, key)| key);
    let _ = app.update(roll::Message::Add { start: 0, key: 60 }.into());
    let _ = app.update(roll::Message::End.into());
    let _ = app.update(roll::Message::Begin { index: 0, edge: None, pick: timeline::Pick::Replace }.into());
    let _ = app.update(roll::Message::Drag { ticks: 0.0, keys: 3, bypass: false }.into());
    assert_eq!(held(&app), Some(63));
    let _ = app.update(roll::Message::Drag { ticks: 480.0, keys: -2, bypass: false }.into());
    assert_eq!(held(&app), Some(58));
    let _ = app.update(roll::Message::End.into());
    assert_eq!(held(&app), None);
    // Resizing makes no sound.
    let _ = app.update(roll::Message::Begin { index: 0, edge: Some(timeline::Edge::End), pick: timeline::Pick::Replace }.into());
    let _ = app.update(roll::Message::Drag { ticks: 480.0, keys: 4, bypass: false }.into());
    assert_eq!(held(&app), None);
    let _ = app.update(roll::Message::End.into());
}

#[test]
fn channel_preview_holds_its_note_until_a_tick_after_its_length() {
    use std::time::{Duration, Instant};
    let mut app = app();
    let id = app.selected_channel.unwrap();
    let _ = app.update(crate::panels::channel_rack::Message::Preview(id).into());
    assert_eq!(app.session.previews().len(), 1);
    // A second preview restarts the note instead of adding another.
    let _ = app.update(crate::panels::channel_rack::Message::Preview(id).into());
    assert_eq!(app.session.previews().len(), 1);
    app.session.release_previews(Instant::now());
    assert_eq!(app.session.previews().len(), 1, "still within its length");
    app.session.release_previews(Instant::now() + Duration::from_secs(1));
    assert!(app.session.previews().is_empty());
}
