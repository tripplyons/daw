//! Drags, drops, and their cancels, as the panels report them.

use daw_model::{ClipId, InsertId, MASTER};

use super::*;
use crate::menu::{Item as MenuItem, Message as Menu};
use crate::panels::carry::{self, Item};
use crate::panels::{channel_rack as rack, mixer};

fn clip(app: &mut App, track: usize, start: u64) -> ClipId {
    app.project.add_clip(track, start, ClipSource::Pattern(app.selected_pattern))
}

fn places(app: &App) -> Vec<(u64, usize)> {
    app.project.playlist.clips.iter().map(|c| (c.start, c.track)).collect()
}

/// Press on something at the window's corner, drag it over the element at `path`, and let go.
fn carry_to(app: &mut App, item: Item, path: &str) {
    let _ = app.update(Message::MouseMoved(Point::new(10.0, 10.0)));
    let _ = app.update(carry::Message::Grab(item).into());
    let _ = app.update(Message::MouseMoved(Point::new(300.0, 300.0)));
    let _ = app.update(carry::Message::Over(path.into()).into());
    let _ = app.update(Message::MouseReleased);
}

#[test]
fn escape_puts_dragged_clips_back_and_leaves_nothing_to_undo() {
    let mut app = app();
    let bar = app.project.signature.ticks_per_bar();
    let id = clip(&mut app, 0, 0);
    let undo = app.undo.len();
    let _ = app.update(list::Message::Begin { id, edge: None, pick: timeline::Pick::Replace }.into());
    let _ = app.update(list::Message::Drag { ticks: bar as f64, tracks: 2, bypass: false }.into());
    assert_eq!((app.playlist.drag_preview[0].start, app.playlist.drag_preview[0].track), (bar, 2));
    let _ = app.update(list::Message::Cancel.into());
    // The button comes up after Escape.
    let _ = app.update(list::Message::End.into());
    assert_eq!(places(&app), vec![(0, 0)]);
    assert_eq!((app.undo.len(), app.redo.len()), (undo, 0));
}

#[test]
fn escape_puts_dragged_notes_points_and_sliders_back() {
    let mut app = app();
    let _ = app.update(roll::Message::Add { start: 480, key: 60 }.into());
    let _ = app.update(roll::Message::End.into());
    let undo = app.undo.len();
    let _ = app.update(roll::Message::Begin { index: 0, edge: None, pick: timeline::Pick::Replace }.into());
    let _ = app.update(roll::Message::Drag { ticks: 960.0, keys: 5, bypass: false }.into());
    assert_eq!(roll_notes(&app)[0].key, 65);
    let _ = app.update(roll::Message::Cancel.into());
    assert_eq!((roll_notes(&app)[0].start, roll_notes(&app)[0].key), (480, 60));
    assert_eq!(app.undo.len(), undo);

    let before = app.project.mixer.insert(MASTER).unwrap().volume;
    let _ = app.update(mixer::Message::Volume(MASTER, 0.2).into());
    let _ = app.update(mixer::Message::Volume(MASTER, 0.1).into());
    let _ = app.update(Message::CancelEdit);
    assert_eq!(app.project.mixer.insert(MASTER).unwrap().volume, before);
    assert_eq!(app.undo.len(), undo);
    // With no drag under way there is nothing to take back.
    let _ = app.update(Message::CancelEdit);
    assert_eq!(app.undo.len(), undo);
}

#[test]
fn a_group_stops_together_at_the_edge() {
    let mut app = app();
    let bar = app.project.signature.ticks_per_bar();
    let first = clip(&mut app, 0, bar);
    clip(&mut app, 2, 3 * bar);
    let _ = app.update(list::Message::BoxSelect { from: (0.0, 0), to: (8.0 * bar as f64, 3), additive: false }.into());
    assert_eq!(app.playlist.selected.len(), 2);
    let _ = app.update(list::Message::Begin { id: first, edge: None, pick: timeline::Pick::Replace }.into());
    let _ = app.update(list::Message::Drag { ticks: -4.0 * bar as f64, tracks: -5, bypass: false }.into());
    let _ = app.update(list::Message::End.into());
    assert_eq!(places(&app), vec![(0, 0), (2 * bar, 2)], "the spacing stays");
}

#[test]
fn arrow_keys_nudge_selected_clips() {
    let mut app = app();
    app.project.grid = Grid::Division(4);
    let bar = app.project.signature.ticks_per_bar();
    let id = clip(&mut app, 1, bar);
    focus(&mut app, Panel::Playlist);
    let _ = app.update(list::Message::SelectClip(id).into());
    let arrow = |app: &mut App, code, named| { let _ = app.update(press(code, Key::Named(named), Modifiers::empty())); };
    arrow(&mut app, Code::ArrowRight, keyboard::key::Named::ArrowRight);
    arrow(&mut app, Code::ArrowDown, keyboard::key::Named::ArrowDown);
    assert_eq!(places(&app), vec![(bar + app.project.signature.ticks_per_bar() / 4, 2)]);
    let _ = app.update(Message::Action(Action::Undo));
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(places(&app), vec![(bar, 1)]);
}

#[test]
fn painted_steps_are_one_undo_step() {
    let mut app = app();
    let id = app.project.channels[0].id;
    let undo = app.undo.len();
    let _ = app.update(rack::Message::Steps { id, from: 0, to: 3, on: true }.into());
    let _ = app.update(rack::Message::Steps { id, from: 3, to: 6, on: true }.into());
    let _ = app.update(Message::MouseReleased);
    let starts = |app: &App| { let mut s: Vec<_> = app.project.pattern(app.selected_pattern).unwrap().notes(id).iter().map(|n| n.start / 240).collect(); s.sort(); s };
    assert_eq!(starts(&app), (0..=6).collect::<Vec<_>>(), "a step crossed twice gets one note");
    assert_eq!(app.undo.len(), undo + 1);
    // Right to left, off.
    let _ = app.update(rack::Message::Steps { id, from: 6, to: 2, on: false }.into());
    let _ = app.update(Message::MouseReleased);
    assert_eq!(starts(&app), vec![0, 1]);
    assert_eq!(app.undo.len(), undo + 2);
}

#[test]
fn channels_and_inserts_move_by_dragging() {
    let mut app = app();
    let a = app.project.channels[0].id;
    let b = app.project.add_channel("B", daw_model::Source::Synth(Default::default()));
    let c = app.project.add_channel("C", daw_model::Source::Synth(Default::default()));
    let order = |app: &App| app.project.channels.iter().map(|c| c.id).collect::<Vec<_>>();
    let undo = app.undo.len();

    carry_to(&mut app, Item::Channel(a), &format!("root/desk/drop-rack/drop-ch-{}/x", c.0));
    assert_eq!(order(&app), vec![b, c, a]);
    carry_to(&mut app, Item::Channel(a), &format!("root/desk/drop-rack/drop-ch-{}-steps/x", b.0));
    assert_eq!(order(&app), vec![a, b, c], "over the steps counts too");
    assert_eq!(app.undo.len(), undo + 2);

    carry_to(&mut app, Item::Channel(a), "root/desk/drop-ins-3");
    assert_eq!(app.project.channel(a).unwrap().insert, InsertId(3));
    assert_eq!(app.selected_insert, InsertId(3));

    let undo = app.undo.len();
    let (first, last) = (app.project.mixer.inserts[1].id, app.project.mixer.inserts[3].id);
    carry_to(&mut app, Item::Insert(first), &format!("root/desk/drop-ins-{}", last.0));
    assert_eq!(app.project.mixer.inserts[3].id, first);
    // The master is no place for another insert, and nothing is no place at all.
    carry_to(&mut app, Item::Insert(first), "root/desk/drop-ins-0");
    carry_to(&mut app, Item::Insert(first), "");
    assert_eq!(app.project.mixer.inserts[0].id, MASTER);
    assert_eq!(app.undo.len(), undo + 1);
}

#[test]
fn effects_move_within_and_between_inserts() {
    let mut app = app();
    let (one, two) = (app.project.mixer.inserts[1].id, app.project.mixer.inserts[2].id);
    let (x, y) = (test_plugin(&mut app), test_plugin(&mut app));
    for insert in &mut app.project.mixer.inserts { insert.effects.clear(); }
    app.project.mixer.insert_mut(one).unwrap().effects = vec![x, y];
    let chain = |app: &App, id| app.project.mixer.insert(id).unwrap().effects.clone();

    carry_to(&mut app, Item::Effect(x), &format!("root/desk/drop-ins-{}-pane/drop-fx-{}", one.0, y.0));
    assert_eq!(chain(&app, one), vec![y, x]);
    carry_to(&mut app, Item::Effect(y), &format!("root/desk/drop-ins-{}", two.0));
    assert_eq!((chain(&app, one), chain(&app, two)), (vec![x], vec![y]));
    carry_to(&mut app, Item::Effect(x), &format!("root/desk/drop-ins-{}-pane/drop-fx-{}", two.0, y.0));
    assert_eq!((chain(&app, one), chain(&app, two)), (vec![], vec![x, y]));
}

#[test]
fn a_dragged_tile_trades_places_and_a_still_press_does_nothing() {
    let mut app = app();
    let leaves = app.layout().leaves();
    let (a, b) = (leaves[0], leaves[1]);
    carry_to(&mut app, Item::Tile(a), &format!("root/desk/tile-{}/x", b.0));
    assert_eq!(app.layout().leaves()[..2], [b, a]);
    let _ = app.update(carry::Message::Grab(Item::Tile(a)).into());
    let _ = app.update(carry::Message::Over(format!("root/desk/tile-{}", b.0)).into());
    let _ = app.update(Message::MouseReleased);
    assert_eq!(app.layout().leaves()[..2], [b, a]);
    assert!(app.carry.is_none());
    assert!(app.undo.is_empty(), "the layout is not part of the song");
}

#[test]
fn wavs_dropped_on_a_track_stack_downwards_as_one_undo_step() {
    let dir = std::env::temp_dir().join(format!("daw-drop-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (kick, snare) = (dir.join("kick.wav"), dir.join("snare.wav"));
    write_wav(&kick, 48_000);
    write_wav(&snare, 48_000);
    let mut app = app();
    let undo = app.undo.len();
    let tracks = app.project.playlist.tracks.len();
    let _ = app.update(list::Message::Drop { paths: vec![kick, snare], start: 960, track: tracks - 1 }.into());
    assert_eq!(places(&app), vec![(960, tracks - 1), (960, tracks)]);
    assert!(app.project.playlist.tracks.len() > tracks);
    assert_eq!(app.undo.len(), undo + 1);

    let _ = app.update(list::Message::Drop { paths: vec![dir.join("none.wav")], start: 0, track: 0 }.into());
    assert_eq!(app.undo.len(), undo + 1, "a file that cannot be read changes nothing");
    assert!(app.status.contains("could not read"), "{}", app.status);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn dragging_the_tempo_is_one_undo_step_within_its_range() {
    let mut app = app();
    let (before, undo) = (app.project.bpm, app.undo.len());
    let _ = app.update(Message::BpmDrag(before + 5.0));
    let _ = app.update(Message::BpmDrag(1e9));
    let _ = app.update(Message::MouseReleased);
    assert_eq!(app.project.bpm, *Project::BPM.end());
    assert_eq!(app.undo.len(), undo + 1);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(app.project.bpm, before);
}

#[test]
fn renaming_an_insert_starts_from_the_name_it_shows() {
    let mut app = app();
    let channel = app.project.channels[0].clone();
    let own = app.project.mixer.insert(channel.insert).unwrap().name.clone();
    let _ = app.update(Menu::OpenRename(MenuItem::Insert(channel.insert)).into());
    assert_eq!(app.menu.as_ref().unwrap().rename.as_deref(), Some(channel.name.as_str()));
    let _ = app.update(Menu::Close.into());
    assert_eq!(app.project.mixer.insert(channel.insert).unwrap().name, own, "an untouched name keeps following the channel");
    assert!(app.undo.is_empty());
}

#[test]
fn hints_and_following_are_on_until_turned_off() {
    let old: crate::config::Config = serde_json::from_str("{}").unwrap();
    assert!(old.hints && old.follow_playhead);
}

#[test]
fn a_cancelled_drag_leaves_the_project_saved_and_redo_in_place() {
    let mut app = app();
    let _ = app.update(mixer::Message::Volume(MASTER, 0.5).into());
    let _ = app.update(Message::EndEdit);
    let _ = app.update(Message::Action(Action::Undo));
    app.dirty = false;
    let before = app.project.mixer.insert(MASTER).unwrap().volume;
    let _ = app.update(mixer::Message::Volume(MASTER, 0.2).into());
    assert!(app.dirty && app.redo.is_empty());
    let _ = app.update(Message::CancelEdit);
    assert_eq!(app.project.mixer.insert(MASTER).unwrap().volume, before);
    assert!(!app.dirty);
    let _ = app.update(Message::Action(Action::Redo));
    assert_eq!(app.project.mixer.insert(MASTER).unwrap().volume, 0.5);
}

#[test]
fn cancelling_a_drag_keeps_what_was_recorded_during_it() {
    let mut app = app();
    let _ = app.update(mixer::Message::Volume(MASTER, 0.2).into());
    // A played note ends while the fader is held.
    app.checkpoint();
    let channel = app.project.channels[0].id;
    app.project.pattern_mut(app.selected_pattern).unwrap().notes_mut(channel).push(daw_model::Note { start: 0, key: 60, length: 240, velocity: 0.8 });
    let undo = app.undo.len();
    let _ = app.update(Message::CancelEdit);
    assert_eq!(app.project.pattern(app.selected_pattern).unwrap().notes(channel).len(), 1);
    assert_eq!(app.undo.len(), undo);
    assert!(app.dirty);
}

#[test]
fn a_cancelled_clock_drag_puts_the_start_marker_back() {
    let mut app = app();
    let bar = app.project.signature.ticks_per_bar() as f64;
    app.set_clock([0.0, 0.0, 4.3 * bar]);
    let before = app.clock();
    let _ = app.update(Message::Scrub(8.0 * bar));
    assert_eq!(app.song_start, 8.0 * bar);
    app.set_clock(before);
    assert_eq!((app.song_start, app.position), (0.0, 4.3 * bar));
}
