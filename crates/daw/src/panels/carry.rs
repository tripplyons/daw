//! Things in the workspace that move by dragging them: channels, mixer
//! inserts, effects, and whole tiles. A press on one still clicks it; the
//! drag begins once the pointer leaves the press point. Plugins dragged in
//! from the browser are handled in `browser`.

use daw_model::layout::TileId;
use daw_model::{ChannelId, InsertId, InstanceId};
use rune::{Cursor, Drag as Gesture, El, Phase, Tx, el, row, text};

use super::browser::DropZone;
use crate::app::{App, Message as AppMessage};
use crate::input::Point;
use crate::theme::{self, C};
use crate::ui::{self, widgets};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Channel(ChannelId),
    Insert(InsertId),
    Effect(InstanceId),
    Tile(TileId),
}

/// Where the held item would go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spot {
    /// The place of this channel, insert, or effect; the ones between move over.
    Place(Item),
    /// A channel's output, or an effect to the end of the chain.
    Onto(InsertId),
    /// Trade places with this tile.
    Swap(TileId),
}

#[derive(Debug, Clone, Copy)]
pub struct Carry {
    pub item: Item,
    from: Point,
    /// Whether the pointer has left the press point; a still press is a click.
    pub moved: bool,
    spot: Option<Spot>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Grab(Item),
    /// The path of the element under the pointer.
    Over(String),
}

impl From<Message> for AppMessage {
    fn from(message: Message) -> Self {
        AppMessage::Carry(message)
    }
}

/// Pixels the pointer must move before a press becomes a drag.
const DRAG_DISTANCE: f32 = 4.0;

pub fn update(app: &mut App, message: Message) {
    match message {
        Message::Grab(item) => app.carry = Some(Carry { item, from: app.cursor, moved: false, spot: None }),
        Message::Over(path) => {
            let Some(item) = app.carry.map(|c| c.item) else { return };
            let spot = spot_in(app, item, &path);
            if let Some(carry) = &mut app.carry { carry.spot = spot; }
        }
    }
}

pub fn moved(app: &mut App, point: Point) {
    if let Some(carry) = &mut app.carry {
        carry.moved |= point.distance(carry.from) >= DRAG_DISTANCE;
    }
}

/// The key that marks an effect's row as a place to drop.
pub fn effect_key(id: InstanceId) -> String {
    format!("drop-fx-{}", id.0)
}

/// What dropping `item` does on the element at `path`: the innermost part
/// that means something for it, if that would change anything.
fn spot_in(app: &App, item: Item, path: &str) -> Option<Spot> {
    let parts: Vec<&str> = path.split('/').collect();
    if let Item::Tile(held) = item {
        let tile = parts.iter().find_map(|p| Some(TileId(p.strip_prefix("tile-")?.parse().ok()?)))?;
        return (tile != held).then_some(Spot::Swap(tile));
    }
    if let Item::Effect(held) = item
        && let Some(id) = parts.iter().find_map(|p| Some(InstanceId(p.strip_prefix("drop-fx-")?.parse().ok()?)))
    {
        return (id != held).then_some(Spot::Place(Item::Effect(id)));
    }
    super::browser::zones_in(path).into_iter().rev().find_map(|zone| match (item, zone) {
        (Item::Channel(held), DropZone::Channel(id)) => (id != held).then_some(Spot::Place(Item::Channel(id))),
        (Item::Channel(held), DropZone::Insert(id)) => (app.project.channel(held)?.insert != id).then_some(Spot::Onto(id)),
        // The master stays first.
        (Item::Insert(held), DropZone::Insert(id)) => (id != held && id != daw_model::MASTER).then_some(Spot::Place(Item::Insert(id))),
        (Item::Effect(held), DropZone::Insert(id)) => (app.project.mixer.insert(id)?.effects.last() != Some(&held)).then_some(Spot::Onto(id)),
        _ => None,
    })
}

/// Move `held` to where `target` is.
fn reorder<T>(list: &mut Vec<T>, held: impl Fn(&T) -> bool, target: impl Fn(&T) -> bool) {
    let (Some(from), Some(to)) = (list.iter().position(held), list.iter().position(target)) else { return };
    let moved = list.remove(from);
    list.insert(to, moved);
}

fn insert_of(app: &App, effect: InstanceId) -> Option<InsertId> {
    app.project.mixer.inserts.iter().find(|i| i.effects.contains(&effect)).map(|i| i.id)
}

/// Let go of the held item.
pub fn released(app: &mut App) {
    let Some(Carry { item, moved: true, spot: Some(spot), .. }) = app.carry.take() else { return };
    if let (Item::Tile(held), Spot::Swap(tile)) = (item, spot) {
        app.layout_mut().swap_tiles(held, tile);
        return;
    }
    let status = label(app, item, Some(spot));
    app.checkpoint();
    match (item, spot) {
        (Item::Channel(held), Spot::Place(Item::Channel(id))) => reorder(&mut app.project.channels, |c| c.id == held, |c| c.id == id),
        (Item::Channel(held), Spot::Onto(insert)) => {
            if let Some(channel) = app.project.channel_mut(held) { channel.insert = insert; }
            app.selected_insert = insert;
        }
        (Item::Insert(held), Spot::Place(Item::Insert(id))) => reorder(&mut app.project.mixer.inserts, |i| i.id == held, |i| i.id == id),
        (Item::Effect(held), Spot::Place(Item::Effect(id))) => {
            let Some(to) = insert_of(app, id) else { return };
            if insert_of(app, held) == Some(to) {
                if let Some(insert) = app.project.mixer.insert_mut(to) { reorder(&mut insert.effects, |e| *e == held, |e| *e == id); }
            } else {
                move_effect(app, held, to, Some(id));
            }
        }
        (Item::Effect(held), Spot::Onto(insert)) => move_effect(app, held, insert, None),
        _ => {}
    }
    app.edited();
    app.set_status(status);
}

fn move_effect(app: &mut App, held: InstanceId, to: InsertId, before: Option<InstanceId>) {
    for insert in &mut app.project.mixer.inserts { insert.effects.retain(|e| *e != held); }
    let Some(insert) = app.project.mixer.insert_mut(to) else { return };
    let at = before.and_then(|id| insert.effects.iter().position(|e| *e == id)).unwrap_or(insert.effects.len());
    insert.effects.insert(at, held);
    app.selected_insert = to;
}

fn name(app: &App, item: Item) -> String {
    match item {
        Item::Channel(id) => app.project.channel(id).map(|c| c.name.clone()).unwrap_or_default(),
        Item::Insert(id) => app.project.insert_label(id),
        Item::Effect(id) => app.project.plugin(id).map(|p| p.plugin.name.clone()).unwrap_or_default(),
        Item::Tile(id) => super::sentence(&app.layout().panel(id).to_string()),
    }
}

fn label(app: &App, item: Item, spot: Option<Spot>) -> String {
    let held = name(app, item);
    match (item, spot) {
        (Item::Channel(_), Some(Spot::Onto(id))) => format!("Send {held} to {}", app.project.insert_label(id)),
        (Item::Tile(_), Some(Spot::Swap(id))) => format!("Swap {held} with {}", name(app, Item::Tile(id))),
        (_, Some(Spot::Place(at))) => format!("Move {held} to the place of {}", name(app, at)),
        (_, Some(Spot::Onto(id))) => format!("Move {held} to {}", app.project.insert_label(id)),
        _ => held,
    }
}

/// The spot under the pointer, once a drag is under way.
pub fn spot(app: &App) -> Option<Spot> {
    app.carry.filter(|c| c.moved)?.spot
}

/// The label that follows the pointer.
pub fn drag_label(app: &App) -> Option<El> {
    let carry = app.carry.filter(|c| c.moved)?;
    let tag = widgets::popover(row().h(26.0).px(10.0).gap(6.0).center_y()
        .child(el().size(6.0, 6.0).radius(3.0).fill(if carry.spot.is_some() { C.accent } else { C.text_faint }))
        .child(text(label(app, carry.item, carry.spot)).font(theme::LABEL).color(C.text).single_line()));
    Some(tag.absolute(app.cursor.x + 14.0, app.cursor.y + 10.0).key("carry-label").inert())
}

/// Let `content` be picked up as `item`. A press sends `press`, as a button's would.
pub fn source(app: &App, item: Item, press: Option<AppMessage>, content: El) -> El {
    let held = app.carry.is_some_and(|c| c.moved && c.item == item);
    let content = if held { content.opacity(0.5).cursor(Cursor::Grabbing) } else { content };
    content.on_drag(move |app: &mut App, d: &mut Gesture, tx: &mut Tx| {
        let [x, y] = d.window_point();
        let scale = f32::from(app.config.ui_scale) / 100.0;
        ui::send(app, tx, AppMessage::MouseMoved(Point::new(x / scale, y / scale)));
        match d.phase {
            Phase::Down => {
                ui::touch(app);
                tx.blur();
                if let Some(press) = &press { ui::send(app, tx, press.clone()); }
                ui::send(app, tx, Message::Grab(item).into());
            }
            Phase::Move => {
                // Only the tiles hold drop places; toasts and the label float above them.
                tx.element_at_in("desk", x, y, |app: &mut App, picked, tx| {
                    let path = picked.map(|p| p.path().to_string()).unwrap_or_default();
                    ui::send(app, tx, Message::Over(path).into());
                });
            }
            Phase::Up => {
                if d.cancelled() { app.carry = None; }
                ui::send(app, tx, AppMessage::MouseReleased);
            }
        }
    })
}
