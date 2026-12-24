//! Interactive canvases: the piano roll, playlist, and automation editor.
//!
//! A canvas is a `Program` that turns pointer events into messages and
//! paints a `Frame`. Its state (the drag in progress, the last click) lives
//! in the app's UI state, keyed by the canvas. The frame becomes one Rune
//! shape for each run of fills and strokes, with text and rounded boxes
//! between them, so later drawing stays on top.
//!
//! What every canvas does the same way lives here, over the `Axis` pair a
//! program describes: scroll bars, zoom buttons, pinch zoom, panning with
//! the middle button, scrolling at the edges while dragging, and Escape,
//! which cancels a drag.

use std::any::Any;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rune::{Color, Drag, El, LineCap, Phase, PointerButton, Shape, Tx, canvas as shape_el, col, el, row, text};

use crate::app::{App, Message};
use crate::input::{Modifiers, Point, Rectangle, ScrollDelta, Size};
use crate::theme::{self, C};

pub mod mouse {
    pub use crate::input::ScrollDelta;
    use crate::input::{Point, Rectangle};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Button {
        Left,
        Right,
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum Event {
        ButtonPressed(Button),
        ButtonReleased(Button),
        CursorMoved { position: Point },
        WheelScrolled { delta: ScrollDelta },
        /// Escape during a drag: put everything back as it was before the
        /// press. No `ButtonReleased` follows.
        Cancelled,
    }

    /// Where the pointer is, in the canvas's points.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum Cursor {
        Available(Point),
        Unavailable,
    }

    impl Cursor {
        pub fn position(self) -> Option<Point> {
            match self {
                Cursor::Available(p) => Some(p),
                Cursor::Unavailable => None,
            }
        }

        /// The position relative to `bounds`, when inside it.
        pub fn position_in(self, bounds: Rectangle) -> Option<Point> {
            let p = self.position()?;
            bounds.contains(p).then(|| Point::new(p.x - bounds.x, p.y - bounds.y))
        }

        /// The position relative to `origin`, inside or not.
        pub fn position_from(self, origin: Point) -> Option<Point> {
            let p = self.position()?;
            Some(Point::new(p.x - origin.x, p.y - origin.y))
        }

    }

    /// The pointer shape over a canvas.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub enum Interaction {
        #[default]
        Idle,
        Pointer,
        Grab,
        Grabbing,
        Crosshair,
        ResizingHorizontally,
        ResizingVertically,
    }

    #[allow(non_upper_case_globals)]
    impl Interaction {
        pub fn default() -> Interaction {
            Interaction::Idle
        }
    }
}

use mouse::{Button, Cursor, Interaction};

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Mouse(mouse::Event),
    Keyboard(crate::input::Event),
}

/// Whether a canvas used an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Captured,
    Ignored,
}

/// What a canvas does with an event: send a message, redraw, or both.
#[derive(Debug, Clone)]
pub struct Action {
    message: Option<Message>,
    status: Status,
}

impl Action {
    pub fn publish(message: impl Into<Message>) -> Action {
        Action { message: Some(message.into()), status: Status::Ignored }
    }

    pub fn request_redraw() -> Action {
        Action { message: None, status: Status::Ignored }
    }

    pub fn capture() -> Action {
        Action { message: None, status: Status::Captured }
    }

    pub fn and_capture(mut self) -> Action {
        self.status = Status::Captured;
        self
    }

    #[cfg(test)]
    pub fn into_inner(self) -> (Option<Message>, (), Status) {
        (self.message, (), self.status)
    }

}

/// One direction a canvas scrolls in. Its units are the program's own, such
/// as ticks or rows, counted from the left or the top.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Axis {
    /// The first unit shown.
    pub start: f64,
    /// How many units fit.
    pub shown: f64,
    /// How many units there are.
    pub total: f64,
    /// Where the units begin in the canvas, past its headers, and how many
    /// pixels they fill.
    pub origin: f32,
    pub extent: f32,
    /// Scrolls in whole units.
    pub rows: bool,
}

impl Axis {
    /// `total` grows to cover what shows, for views scrolled past the end.
    pub fn new(start: f64, shown: f64, total: f64, origin: f32, extent: f32, rows: bool) -> Self {
        Axis { start, shown, total: total.max(start + shown), origin, extent: extent.max(1.0), rows }
    }

    fn last_start(self) -> f64 {
        (self.total - self.shown).max(0.0)
    }

    fn units(self, pixels: f32) -> f64 {
        f64::from(pixels) * self.shown / f64::from(self.extent)
    }

    /// Where the scroll bar's thumb begins and its length, on a track of `length` pixels.
    fn thumb(self, length: f32) -> (f32, f32) {
        let size = ((self.shown / self.total) as f32 * length).clamp(MIN_THUMB.min(length), length);
        let at = if self.last_start() > 0.0 { (self.start / self.last_start()) as f32 } else { 0.0 };
        (at.clamp(0.0, 1.0) * (length - size), size)
    }
}

/// Thickness of scroll bars.
pub const BAR: f32 = 14.0;
const MIN_THUMB: f32 = 24.0;
/// How close to an edge a drag scrolls the view.
const EDGE_MARGIN: f32 = 12.0;

/// A drag in a canvas, kept so the view can scroll and modifier keys can
/// apply while the pointer rests.
pub struct Held {
    key: &'static str,
    build: Build,
    down: Point,
    moved: bool,
    /// Parts of a row still to scroll.
    carry: [f64; 2],
    last: Instant,
}

/// A view being dragged by its scroll bar or the middle button.
#[derive(Debug, Clone, Copy)]
pub struct Pan {
    pub key: &'static str,
    axes: [Axis; 2],
}

pub trait Program {
    type State: Default + 'static;

    fn update(&self, state: &mut Self::State, event: &Event, bounds: Rectangle, cursor: Cursor) -> Option<Action>;

    fn draw(&self, state: &Self::State, frame: &mut Frame, bounds: Rectangle, cursor: Cursor);

    fn mouse_interaction(&self, _state: &Self::State, _bounds: Rectangle, _cursor: Cursor) -> Interaction {
        Interaction::Idle
    }

    /// The time and row axes.
    fn axes(&self, bounds: Rectangle) -> [Axis; 2];

    /// Scroll either axis so its view starts at this unit.
    fn show(&self, x: Option<f64>, y: Option<f64>) -> Message;

    /// Zoom time (`[steps, 0.0]`) or rows (`[0.0, steps]`), keeping what is at `at` in place.
    fn zoom(&self, steps: [f32; 2], at: Point, bounds: Rectangle) -> Message;

    /// Show all of the content.
    fn fit(&self) -> Message;

    /// Which axes scroll when the drag in progress reaches an edge.
    fn edge_scroll(&self, _state: &Self::State) -> [bool; 2] {
        [false; 2]
    }

    /// What the mouse does here, for the hint line at the bottom of the window.
    fn hint(&self, state: &Self::State, bounds: Rectangle, cursor: Cursor) -> String;
}

/// `Program` with its state as `Any`, so programs that borrow the app can
/// be built and boxed on demand.
pub trait Dyn {
    fn update(&self, state: &mut dyn Any, event: &Event, bounds: Rectangle, cursor: Cursor) -> Option<Action>;
    fn draw(&self, state: &dyn Any, frame: &mut Frame, bounds: Rectangle, cursor: Cursor);
    fn mouse_interaction(&self, state: &dyn Any, bounds: Rectangle, cursor: Cursor) -> Interaction;
    fn new_state(&self) -> Box<dyn Any>;
    fn axes(&self, bounds: Rectangle) -> [Axis; 2];
    fn show(&self, x: Option<f64>, y: Option<f64>) -> Message;
    fn zoom(&self, steps: [f32; 2], at: Point, bounds: Rectangle) -> Message;
    fn fit(&self) -> Message;
    fn edge_scroll(&self, state: &dyn Any) -> [bool; 2];
    fn hint(&self, state: &dyn Any, bounds: Rectangle, cursor: Cursor) -> String;
}

impl<P: Program> Dyn for P {
    fn update(&self, state: &mut dyn Any, event: &Event, bounds: Rectangle, cursor: Cursor) -> Option<Action> {
        Program::update(self, state.downcast_mut().expect("canvas state"), event, bounds, cursor)
    }

    fn draw(&self, state: &dyn Any, frame: &mut Frame, bounds: Rectangle, cursor: Cursor) {
        Program::draw(self, state.downcast_ref().expect("canvas state"), frame, bounds, cursor)
    }

    fn mouse_interaction(&self, state: &dyn Any, bounds: Rectangle, cursor: Cursor) -> Interaction {
        Program::mouse_interaction(self, state.downcast_ref().expect("canvas state"), bounds, cursor)
    }

    fn new_state(&self) -> Box<dyn Any> {
        Box::new(P::State::default())
    }

    fn axes(&self, bounds: Rectangle) -> [Axis; 2] {
        Program::axes(self, bounds)
    }

    fn show(&self, x: Option<f64>, y: Option<f64>) -> Message {
        Program::show(self, x, y)
    }

    fn zoom(&self, steps: [f32; 2], at: Point, bounds: Rectangle) -> Message {
        Program::zoom(self, steps, at, bounds)
    }

    fn fit(&self) -> Message {
        Program::fit(self)
    }

    fn edge_scroll(&self, state: &dyn Any) -> [bool; 2] {
        Program::edge_scroll(self, state.downcast_ref().expect("canvas state"))
    }

    fn hint(&self, state: &dyn Any, bounds: Rectangle, cursor: Cursor) -> String {
        Program::hint(self, state.downcast_ref().expect("canvas state"), bounds, cursor)
    }
}

/// Builds a canvas's program from the app, for drawing and for each event.
pub type Build = Rc<dyn for<'a> Fn(&'a App) -> Box<dyn Dyn + 'a>>;

/// The canvas's size from the last layout.
fn bounds(app: &App, key: &'static str) -> Rectangle {
    let size = app.ui.sizes.borrow().get(key).copied().unwrap_or_default();
    Rectangle::with_size(size)
}

fn cursor(app: &App, key: &'static str) -> Cursor {
    match app.ui.pointer {
        Some((k, p)) if k == key => Cursor::Available(p),
        _ => Cursor::Unavailable,
    }
}

/// Run an event through the canvas's program and send what it publishes.
fn dispatch(app: &mut App, tx: &mut Tx, key: &'static str, build: &Build, event: Event, at: Option<Point>) -> bool {
    let action = {
        let app_ref: &App = app;
        let program = build(app_ref);
        let mut states = app_ref.ui.canvases.borrow_mut();
        let state = states.entry(key).or_insert_with(|| program.new_state());
        let cursor = at.map_or(Cursor::Unavailable, Cursor::Available);
        program.update(state.as_mut(), &event, bounds(app_ref, key), cursor)
    };
    let Some(action) = action else { return false };
    let captured = action.status == Status::Captured || action.message.is_some();
    if let Some(message) = action.message {
        super::send(app, tx, message);
    }
    captured
}

fn modifiers(app: &mut App, tx: &Tx) -> Modifiers {
    let m = super::modifiers(tx.mods());
    app.ui.modifiers = m;
    m
}

fn axes(app: &App, key: &'static str, build: &Build) -> [Axis; 2] {
    build(app).axes(bounds(app, key))
}

fn show(app: &mut App, tx: &mut Tx, build: &Build, x: Option<f64>, y: Option<f64>) {
    let message = build(app).show(x, y);
    super::send(app, tx, message);
}

fn zoom(app: &mut App, tx: &mut Tx, key: &'static str, build: &Build, steps: [f32; 2], at: Option<Point>) {
    let bounds = bounds(app, key);
    let message = {
        let program = build(app);
        // Buttons zoom around the middle of the view.
        let at = at.unwrap_or_else(|| {
            let [x, y] = program.axes(bounds);
            Point::new(x.origin + x.extent / 2.0, y.origin + y.extent / 2.0)
        });
        program.zoom(steps, at, bounds)
    };
    super::send(app, tx, message);
}

/// Pixels per second to scroll for a drag at `p`. A press that starts near
/// an edge is not a reach past it, so then only leaving the area scrolls.
fn edge_speed(p: f32, down: f32, axis: Axis) -> f32 {
    let (from, to) = (axis.origin, axis.origin + axis.extent);
    let low = if down < from + EDGE_MARGIN { from } else { from + EDGE_MARGIN };
    let high = if down > to - EDGE_MARGIN { to } else { to - EDGE_MARGIN };
    let past = if p < low { p - low } else if p > high { p - high } else { 0.0 };
    (past * 24.0).clamp(-1800.0, 1800.0)
}

/// Whether a drag is under way, so the app polls often enough to scroll smoothly.
pub fn held(app: &App) -> bool {
    app.ui.held.is_some()
}

/// Cancel the drag in progress, as Escape does.
pub fn cancel(app: &mut App, tx: &mut Tx) {
    app.ui.dragging = None;
    app.ui.pan = None;
    if let Some(held) = app.ui.held.take() {
        let at = cursor(app, held.key).position();
        dispatch(app, tx, held.key, &held.build, Event::Mouse(mouse::Event::Cancelled), at);
    }
}

/// Scroll the view under a drag that rests at its edge. Returns whether it moved.
pub fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let Some(held) = &mut app.ui.held else { return false };
    let now = Instant::now();
    let seconds = (now - held.last).min(Duration::from_millis(50)).as_secs_f32();
    held.last = now;
    if !held.moved { return false; }
    let (key, build, down, mut carry) = (held.key, held.build.clone(), held.down, held.carry);
    let Some(p) = cursor(app, key).position() else { return false };
    let axes = axes(app, key, &build);
    let allowed = app.ui.canvases.borrow().get(key).map_or([false; 2], |state| build(app).edge_scroll(state.as_ref()));
    let mut to = [None; 2];
    for (i, (at, from)) in [(p.x, down.x), (p.y, down.y)].into_iter().enumerate() {
        let axis = axes[i];
        let speed = if allowed[i] { edge_speed(at, from, axis) } else { 0.0 };
        if speed == 0.0 { carry[i] = 0.0; continue; }
        carry[i] += axis.units(speed * seconds);
        let step = if axis.rows { carry[i].trunc() } else { carry[i] };
        carry[i] -= step;
        // Time has no end: dragging past the last clip makes the song longer.
        let last = if i == 0 { f64::INFINITY } else { axis.last_start().max(axis.start) };
        let start = (axis.start + step).clamp(0.0, last);
        if start != axis.start { to[i] = Some(start); }
    }
    if let Some(held) = &mut app.ui.held { held.carry = carry; }
    if to == [None; 2] { return false; }
    show(app, tx, &build, to[0], to[1]);
    dispatch(app, tx, key, &build, Event::Mouse(mouse::Event::CursorMoved { position: p }), Some(p));
    true
}

/// A modifier key went down or up: a drag at rest follows it at once.
pub fn modifiers_changed(app: &mut App, tx: &mut Tx, m: Modifiers) {
    app.ui.modifiers = m;
    let Some(held) = &app.ui.held else { return };
    let (key, build, moved) = (held.key, held.build.clone(), held.moved);
    let at = cursor(app, key).position();
    dispatch(app, tx, key, &build, Event::Keyboard(crate::input::Event::ModifiersChanged(m)), at);
    if let Some(p) = at.filter(|_| moved) {
        dispatch(app, tx, key, &build, Event::Mouse(mouse::Event::CursorMoved { position: p }), at);
    }
}

/// A scroll bar along the bottom or the right side of a canvas. Dragging the
/// thumb scrolls; a press beside it jumps there first.
fn scroll_bar(key: &'static str, build: &Build, axes: [Axis; 2], down: bool, length: f32) -> El {
    let axis = axes[usize::from(down)];
    let (at, size) = axis.thumb(length);
    let build = build.clone();
    let fits = axis.last_start() <= 0.0;
    let thumb = if down { el().absolute(4.0, at).size(6.0, size) } else { el().absolute(at, 4.0).size(size, 6.0) }
        .radius(3.0).fill(if fits { C.raised.alpha(0.5) } else { C.text_faint.alpha(0.45) });
    let bar = if down { el().size(BAR, length) } else { el().size(length, BAR) };
    let bar = bar.key(format!("{key}-scroll-{}", if down { "y" } else { "x" })).instant_changes()
        .child(if fits { thumb } else { thumb.hover(C.text.alpha(0.25)) })
        .role("scrollbar");
    if fits { return bar; }
    bar.hover_group().on_drag(move |app: &mut App, d: &mut Drag, tx: &mut Tx| {
        if d.phase == Phase::Down {
            super::touch(app);
            let mut axes = self::axes(app, key, &build);
            let i = usize::from(down);
            let p = if down { d.y } else { d.x };
            let (at, size) = axes[i].thumb(length);
            if !(at..at + size).contains(&p) {
                let start = f64::from(((p - size / 2.0) / (length - size).max(1.0)).clamp(0.0, 1.0)) * axes[i].last_start();
                axes[i].start = start;
                show(app, tx, &build, (!down).then_some(start), down.then_some(start));
            }
            // The extent stays as it was at the press, so the thumb keeps
            // up with the pointer.
            app.ui.pan = Some(Pan { key, axes });
        }
        let Some(pan) = app.ui.pan.filter(|p| p.key == key) else { return };
        let axis = pan.axes[usize::from(down)];
        let (_, size) = axis.thumb(length);
        let moved = f64::from(if down { d.dy } else { d.dx } / (length - size).max(1.0)) * axis.last_start();
        let start = if d.cancelled() { axis.start } else { (axis.start + moved).clamp(0.0, axis.last_start()) };
        show(app, tx, &build, (!down).then_some(start), down.then_some(start));
        if d.phase == Phase::Up { app.ui.pan = None; }
    })
}

/// A small button in the corner of a canvas.
fn corner(icon: &'static rune::Icon, size: [f32; 2], key: String, help: &str, act: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    row().key(key).size(size[0], size[1]).center().radius(3.0).cursor(rune::Cursor::Pointer).hover(C.hover).press(C.press)
        .child(rune::icon(icon, 11.0).color(C.text_dim))
        .help(help.to_string())
        .role("button")
        .on_press_tx(move |app: &mut App, tx: &mut Tx| {
            super::touch(app);
            act(app, tx);
        })
}

/// A canvas with its scroll bars and zoom buttons.
fn framed(app: &App, key: &'static str, build: &Build, canvas: El) -> El {
    let bounds = bounds(app, key);
    let axes = axes(app, key, build);
    let command = crate::panels::timeline::COMMAND;
    let zoomer = |icon, size: [f32; 2], name: &str, help: String, steps: [f32; 2]| {
        let build = build.clone();
        corner(icon, size, format!("{key}-{name}"), &help, move |app, tx| zoom(app, tx, key, &build, steps, None))
    };
    use super::icons::{EXPAND, MINUS, PLUS};
    let fit = build.clone();
    let buttons = row().size(66.0, BAR)
        .child(zoomer(&MINUS, [22.0, BAR], "out", format!("Zoom out ({command}+scroll, or pinch)"), [-2.0, 0.0]))
        .child(zoomer(&PLUS, [22.0, BAR], "in", format!("Zoom in ({command}+scroll, or pinch)"), [2.0, 0.0]))
        .child(corner(&EXPAND, [22.0, BAR], format!("{key}-fit"), "Fit everything in view", move |app, tx| {
            let message = fit(app).fit();
            super::send(app, tx, message);
        }));
    let side = col().w(BAR).h_full().fill(C.header)
        .child(scroll_bar(key, build, axes, true, (bounds.height - 32.0).max(1.0)))
        .child(zoomer(&PLUS, [BAR, 16.0], "taller", "Taller rows (Alt+scroll)".into(), [0.0, 2.0]))
        .child(zoomer(&MINUS, [BAR, 16.0], "shorter", "Shorter rows (Alt+scroll)".into(), [0.0, -2.0]));
    let bottom = row().w_full().h(BAR).fill(C.header).border_sides([1.0, 0.0, 0.0, 0.0], C.line)
        .child(scroll_bar(key, build, axes, false, (bounds.width + BAR - 66.0).max(1.0)))
        .child(buttons);
    col().w_full().h_full()
        .child(row().w_full().grow(1.0).min_h(0.0)
            .child(el().grow(1.0).min_w(0.0).h_full().child(canvas))
            .child(side))
        .child(bottom)
}

/// A canvas filling its parent, drawn and driven by the program `build` makes.
pub fn view(app: &App, key: &'static str, build: impl for<'a> Fn(&'a App) -> Box<dyn Dyn + 'a> + 'static) -> El {
    let build: Build = Rc::new(build);
    // Read the size during the build, so Rune builds again when it changes
    // and the first frame already draws at the right size.
    if let Some([w, h]) = rune::memo::layout_size(key) {
        app.ui.sizes.borrow_mut().insert(key, Size::new(w, h));
    }
    let bounds = bounds(app, key);
    let cursor = cursor(app, key);
    let program = build(app);
    let mut frame = Frame::new(bounds.size());
    let interaction = {
        let mut states = app.ui.canvases.borrow_mut();
        let state = states.entry(key).or_insert_with(|| program.new_state());
        if bounds.width >= 1.0 && bounds.height >= 1.0 {
            program.draw(state.as_ref(), &mut frame, bounds, cursor);
        }
        if cursor != Cursor::Unavailable { *app.ui.hint.borrow_mut() = program.hint(state.as_ref(), bounds, cursor); }
        program.mouse_interaction(state.as_ref(), bounds, cursor)
    };
    let interaction = if app.ui.pan.is_some_and(|p| p.key == key) { Interaction::Grabbing } else { interaction };
    let pointer = match interaction {
        Interaction::Idle => rune::Cursor::Default,
        Interaction::Pointer => rune::Cursor::Pointer,
        Interaction::Grab => rune::Cursor::Grab,
        Interaction::Grabbing => rune::Cursor::Grabbing,
        Interaction::Crosshair => rune::Cursor::Crosshair,
        Interaction::ResizingHorizontally => rune::Cursor::ResizeColumn,
        Interaction::ResizingVertically => rune::Cursor::ResizeRow,
    };
    let frame_build = build.clone();
    let (on_drag, on_move, on_wheel, on_pinch, on_right) = (build.clone(), build.clone(), build.clone(), build.clone(), build);
    // Drawings jump to their new place each frame; they never glide.
    let canvas = frame.into_el()
        .instant_changes()
        .key(key)
        .w_full()
        .h_full()
        .cursor(pointer)
        .on_layout(move |app: &mut App, [_, _, w, h]| {
            app.ui.sizes.borrow_mut().insert(key, Size::new(w, h));
        })
        .on_hover_change(move |app: &mut App, inside, _| {
            if !inside && app.ui.pointer.is_some_and(|(k, _)| k == key) && app.ui.dragging != Some(key) {
                app.ui.pointer = None;
            }
        })
        .on_pointer_move_local(move |app: &mut App, p, tx| {
            if app.ui.dragging == Some(key) { return; }
            let point = Point::new(p.x, p.y);
            app.ui.pointer = Some((key, point));
            let m = modifiers(app, tx);
            dispatch(app, tx, key, &on_move, Event::Keyboard(crate::input::Event::ModifiersChanged(m)), Some(point));
            dispatch(app, tx, key, &on_move, Event::Mouse(mouse::Event::CursorMoved { position: point }), Some(point));
        })
        .pointer_buttons([PointerButton::Middle])
        .on_drag(move |app: &mut App, d: &mut Drag, tx: &mut Tx| {
            let point = Point::new(d.x, d.y);
            app.ui.pointer = Some((key, point));
            if tx.button() == PointerButton::Middle {
                // The view follows the hand; the content does not change.
                if d.phase == Phase::Down {
                    super::touch(app);
                    app.ui.pan = Some(Pan { key, axes: axes(app, key, &on_drag) });
                }
                let Some(pan) = app.ui.pan.filter(|p| p.key == key) else { return };
                let (dx, dy) = if d.cancelled() { (0.0, 0.0) } else { (d.dx, d.dy) };
                let [x, y] = pan.axes;
                show(app, tx, &on_drag, Some((x.start - x.units(dx)).max(0.0)), Some((y.start - y.units(dy)).clamp(0.0, y.last_start())));
                if d.phase == Phase::Up { app.ui.pan = None; }
                return;
            }
            match d.phase {
                Phase::Down => {
                    super::touch(app);
                    app.ui.dragging = Some(key);
                    app.ui.held = Some(Held { key, build: on_drag.clone(), down: point, moved: false, carry: [0.0; 2], last: Instant::now() });
                    let m = modifiers(app, tx);
                    dispatch(app, tx, key, &on_drag, Event::Keyboard(crate::input::Event::ModifiersChanged(m)), Some(point));
                    dispatch(app, tx, key, &on_drag, Event::Mouse(mouse::Event::ButtonPressed(Button::Left)), Some(point));
                }
                // Cancelled already, when what it held went away.
                _ if app.ui.held.is_none() => {}
                Phase::Move => {
                    if let Some(held) = &mut app.ui.held { held.moved |= held.down.distance(point) >= 4.0; }
                    let m = modifiers(app, tx);
                    dispatch(app, tx, key, &on_drag, Event::Keyboard(crate::input::Event::ModifiersChanged(m)), Some(point));
                    dispatch(app, tx, key, &on_drag, Event::Mouse(mouse::Event::CursorMoved { position: point }), Some(point));
                }
                Phase::Up => {
                    app.ui.dragging = None;
                    app.ui.held = None;
                    let end = if d.cancelled() { mouse::Event::Cancelled } else { mouse::Event::ButtonReleased(Button::Left) };
                    dispatch(app, tx, key, &on_drag, Event::Mouse(end), Some(point));
                    super::send(app, tx, Message::MouseReleased);
                }
            }
        })
        .on_secondary_press_local(move |app: &mut App, p, tx| {
            super::touch(app);
            let point = Point::new(p.x, p.y);
            app.ui.pointer = Some((key, point));
            let m = modifiers(app, tx);
            dispatch(app, tx, key, &on_right, Event::Keyboard(crate::input::Event::ModifiersChanged(m)), Some(point));
            dispatch(app, tx, key, &on_right, Event::Mouse(mouse::Event::ButtonPressed(Button::Right)), Some(point));
            dispatch(app, tx, key, &on_right, Event::Mouse(mouse::Event::ButtonReleased(Button::Right)), Some(point));
        })
        .on_wheel(move |app: &mut App, w, tx| {
            let point = Point::new(w.x, w.y);
            let mut m = super::modifiers(w.mods);
            // Shift turns a mouse wheel sideways on macOS before it gets here.
            if w.mods.shift { m.insert(Modifiers::SHIFT); }
            app.ui.modifiers = m;
            dispatch(app, tx, key, &on_wheel, Event::Keyboard(crate::input::Event::ModifiersChanged(m)), Some(point));
            let delta = if w.precise { ScrollDelta::Pixels { x: w.dx, y: w.dy } } else { ScrollDelta::Lines { x: w.dx / 20.0, y: w.dy / 20.0 } };
            let used = dispatch(app, tx, key, &on_wheel, Event::Mouse(mouse::Event::WheelScrolled { delta }), Some(point));
            // Wheel steps end continuous edits such as a velocity change.
            if !app.ui.gesturing() { super::send(app, tx, Message::EndEdit); }
            used
        })
        .on_magnify(move |app: &mut App, pinch, tx| {
            // A pinch by a factor is the wheel steps that zoom as far.
            let steps = (1.0 + pinch.delta).max(0.1).ln() / 1.15f32.ln();
            if steps != 0.0 { zoom(app, tx, key, &on_pinch, [steps, 0.0], Some(Point::new(pinch.x, pinch.y))); }
            true
        });
    framed(app, key, &frame_build, canvas)
}

/// A line's look.
#[derive(Debug, Clone, Copy)]
pub struct Stroke {
    pub color: Color,
    pub width: f32,
}

impl Default for Stroke {
    fn default() -> Self {
        Stroke { color: theme::TEXT, width: 1.0 }
    }
}

impl Stroke {
    pub fn with_color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    pub fn with_width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }
}

/// Text drawn at a point, its top-left corner.
#[derive(Debug, Clone)]
pub struct Text {
    pub content: String,
    pub position: Point,
    pub color: Color,
    pub size: f32,
}

impl Default for Text {
    fn default() -> Self {
        Text { content: String::new(), position: Point::ORIGIN, color: theme::TEXT, size: theme::SMALL }
    }
}

/// An outline of lines, open or closed.
#[derive(Debug, Clone, Default)]
pub struct Path {
    subpaths: Vec<(Vec<[f32; 2]>, bool)>,
}

#[derive(Default)]
pub struct Builder {
    path: Path,
}

impl Builder {
    pub fn move_to(&mut self, p: Point) {
        self.path.subpaths.push((vec![[p.x, p.y]], false));
    }

    pub fn line_to(&mut self, p: Point) {
        match self.path.subpaths.last_mut() {
            Some((points, false)) => points.push([p.x, p.y]),
            // A path can start with a line, as from an empty stroke.
            _ => self.move_to(p),
        }
    }

    pub fn close(&mut self) {
        if let Some((_, closed)) = self.path.subpaths.last_mut() {
            *closed = true;
        }
    }
}

impl Path {
    pub fn new(f: impl FnOnce(&mut Builder)) -> Path {
        let mut builder = Builder::default();
        f(&mut builder);
        builder.path
    }

    pub fn line(a: Point, b: Point) -> Path {
        Path { subpaths: vec![(vec![[a.x, a.y], [b.x, b.y]], false)] }
    }

    pub fn rectangle(p: Point, size: Size) -> Path {
        let (x, y, w, h) = (p.x, p.y, size.width, size.height);
        Path { subpaths: vec![(vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]], true)] }
    }

    pub fn circle(center: Point, radius: f32) -> Path {
        let n = 20;
        let points = (0..n)
            .map(|i| {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                [center.x + radius * a.cos(), center.y + radius * a.sin()]
            })
            .collect();
        Path { subpaths: vec![(points, true)] }
    }
}

/// A layer and a fingerprint of what it draws. The fingerprint keys the
/// layer's element, so a layer keeps its element only while it draws the same
/// thing. Keyed by position instead, removing a note would hand its slot (and
/// its fill) to the layer after it, and Rune would fade the colour across.
enum Layer {
    Shape(Shape, DefaultHasher),
    El(El, u64),
}

fn fingerprint(parts: &[f32], color: Color, extra: &str) -> u64 {
    let mut h = DefaultHasher::new();
    for v in parts.iter().chain(&[color.r, color.g, color.b, color.a]) { v.to_bits().hash(&mut h); }
    extra.hash(&mut h);
    h.finish()
}

/// What a canvas paints, in order.
pub struct Frame {
    size: Size,
    layers: Vec<Layer>,
}

impl Frame {
    pub fn new(size: Size) -> Frame {
        Frame { size, layers: Vec::new() }
    }

    fn shape(&mut self, points: &[[f32; 2]], color: Color, f: impl FnOnce(Shape) -> Shape) {
        if !matches!(self.layers.last(), Some(Layer::Shape(..))) {
            self.layers.push(Layer::Shape(Shape::new(), DefaultHasher::new()));
        }
        if let Some(Layer::Shape(shape, hash)) = self.layers.last_mut() {
            for [x, y] in points { x.to_bits().hash(hash); y.to_bits().hash(hash); }
            for v in [color.r, color.g, color.b, color.a] { v.to_bits().hash(hash); }
            *shape = f(std::mem::take(shape));
        }
    }

    pub fn fill_rectangle(&mut self, p: Point, size: Size, color: Color) {
        if size.width <= 0.0 || size.height <= 0.0 || color.a <= 0.0 {
            return;
        }
        let (x, y, w, h) = (p.x, p.y, size.width, size.height);
        let points = vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
        self.shape(&points, color, |s| s.fill(points.clone(), color));
    }

    pub fn stroke_rectangle(&mut self, p: Point, size: Size, stroke: Stroke) {
        self.stroke(&Path::rectangle(Point::new(p.x + 0.5, p.y + 0.5), Size::new(size.width - 1.0, size.height - 1.0)), stroke);
    }

    pub fn stroke(&mut self, path: &Path, stroke: Stroke) {
        for (points, closed) in &path.subpaths {
            let points = points.clone();
            let closed = *closed;
            self.shape(&points.clone(), stroke.color, |s| s.stroke_with(points, closed, stroke.width, LineCap::Butt, stroke.color));
        }
    }

    pub fn fill(&mut self, path: &Path, color: Color) {
        for (points, _) in &path.subpaths {
            let points = points.clone();
            self.shape(&points.clone(), color, |s| s.fill(points, color));
        }
    }

    pub fn fill_text(&mut self, t: Text) {
        if t.content.is_empty() {
            return;
        }
        let style = if (t.size - theme::SMALL).abs() < 0.01 { theme::CANVAS } else { rune::TextStyle { size: t.size, ..theme::CANVAS } };
        let id = fingerprint(&[t.position.x, t.position.y, t.size], t.color, &t.content);
        self.layers.push(Layer::El(text(t.content).font(style).color(t.color).single_line().absolute(t.position.x, t.position.y), id));
    }

    /// A rounded box, such as a note or clip body.
    pub fn round_rectangle(&mut self, p: Point, size: Size, radius: f32, color: Color) {
        if size.width <= 0.0 || size.height <= 0.0 {
            return;
        }
        let radius = radius.min(size.width / 2.0).min(size.height / 2.0);
        let id = fingerprint(&[p.x, p.y, size.width, size.height, radius], color, "");
        self.layers.push(Layer::El(el().absolute(p.x, p.y).size(size.width, size.height).radius(radius).fill(color), id));
    }

    pub fn into_el(self) -> El {
        let (w, h) = (self.size.width, self.size.height);
        let mut root = el().clip_rounded(0.0);
        // Two layers can draw the same thing; the count keeps their keys apart.
        let mut seen: HashMap<u64, u32> = HashMap::new();
        for layer in self.layers {
            let (element, id) = match layer {
                Layer::Shape(shape, hash) => (shape_el(shape).absolute(0.0, 0.0).size(w, h), hash.finish()),
                Layer::El(element, id) => (element, id),
            };
            let n = seen.entry(id).or_default();
            root = root.child(element.key(format!("{id:x}-{n}")));
            *n += 1;
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbs_show_where_the_view_is_and_never_vanish() {
        let axis = |start, total| Axis::new(start, 100.0, total, 0.0, 200.0, false);
        assert_eq!(axis(0.0, 400.0).thumb(200.0), (0.0, 50.0));
        assert_eq!(axis(300.0, 400.0).thumb(200.0), (150.0, 50.0));
        assert_eq!(axis(0.0, 50.0).thumb(200.0), (0.0, 200.0), "everything fits");
        assert_eq!(axis(0.0, 1e6).thumb(200.0).1, MIN_THUMB);
        assert_eq!(axis(500.0, 400.0).total, 600.0, "a view past the end counts as content");
    }

    #[test]
    fn edges_scroll_faster_the_further_a_drag_passes_them() {
        let axis = Axis::new(0.0, 100.0, 400.0, 40.0, 200.0, false);
        assert_eq!(edge_speed(140.0, 140.0, axis), 0.0);
        assert!(edge_speed(236.0, 140.0, axis) > 0.0);
        assert!(edge_speed(260.0, 140.0, axis) > edge_speed(236.0, 140.0, axis));
        assert!(edge_speed(42.0, 140.0, axis) < 0.0);
        assert_eq!(edge_speed(236.0, 235.0, axis), 0.0, "a press beside the edge stays put");
        assert!(edge_speed(245.0, 235.0, axis) > 0.0);
    }
}
