//! One-click clip sources. Keep the active choice in sight even
//! when there are more sources than the tile can show.
use rune::{Color, Cursor, El, Icon, icon, row, spacer, text};

use crate::theme::{self, C};
use crate::ui::{self, widgets::{self, Choice}};

pub struct SourceTab {
    pub choice: Choice,
    pub tint: Color,
    pub icon: &'static Icon,
}

impl SourceTab {
    fn width(&self) -> f32 {
        (40.0 + self.choice.label.chars().count() as f32 * 7.0).clamp(56.0, 146.0)
    }

    fn button(&self) -> El {
        let choice = &self.choice;
        let mut button = row().h(24.0).w(self.width()).px(8.0).gap(6.0).center_y().radius(theme::RADIUS)
            .child(icon(self.icon, 14.0).color(self.tint))
            .child(text(choice.label.clone()).font(theme::LABEL).single_line().truncate().shrink()
                .color(if choice.chosen { C.text } else { C.text_dim }));
        if choice.chosen {
            button = button.fill(theme::mix(C.well, self.tint, 0.22)).border(1.0, self.tint.alpha(0.65));
        } else {
            button = button.fill(C.raised);
        }
        let help = match &choice.detail {
            Some(detail) => format!("{} · {detail}", choice.label),
            None => choice.label.clone(),
        };
        button.hover(C.hover).press(C.press).cursor(Cursor::Pointer).role("button").help(help)
            .on_press_tx(ui::on(choice.message.clone()))
    }
}

pub(super) fn strip(width: f32, tabs: Vec<SourceTab>, add: El) -> El {
    let key = "clip-sources";
    let label = "Place clip";
    let hint = "Click to place · Double-click to open";
    let mut bar = row().w_full().h(34.0).px(8.0).gap(4.0).center_y().fill(C.well)
        .border_sides([0.0, 0.0, 1.0, 0.0], C.line);
    let mut room = width - 16.0;
    if width >= 320.0 {
        bar = bar.child(widgets::label(label).w(68.0));
        room -= 72.0;
    }
    let show_add = width >= 230.0 || tabs.is_empty();
    if show_add { room -= 94.0; }
    let selected = tabs.iter().position(|t| t.choice.chosen).unwrap_or(0);
    let needed = tabs.iter().map(|t| t.width() + 4.0).sum::<f32>();
    let show_hint = room - needed > hint.len() as f32 * 6.5 + 12.0;
    let overflow = needed > room;
    if !tabs.is_empty() && (overflow && room < tabs[selected].width() + 70.0 || !tabs[selected].choice.chosen) {
        let current = tabs.iter().find(|t| t.choice.chosen).map(|t| t.choice.label.clone());
        let choices = tabs.into_iter().map(|t| t.choice).collect();
        bar = bar.child(widgets::select(key, current, label, choices, room.clamp(56.0, 180.0)));
    } else if !tabs.is_empty() {
        // Show the first choices, reserving a slot for a selection beyond them.
        if overflow { room -= 64.0; }
        room -= tabs[selected].width() + 4.0;
        for (i, tab) in tabs.iter().enumerate() {
            if i != selected {
                room -= tab.width() + 4.0;
                if room < 0.0 { continue; }
            }
            bar = bar.child(tab.button());
        }
        if overflow {
            let choices = tabs.into_iter().map(|t| t.choice).collect();
            bar = bar.child(widgets::select(key, Some("All".into()), label, choices, 58.0));
        }
    }
    if show_hint && !overflow {
        bar = bar.child(text(hint.to_owned()).font(theme::SMALL_TEXT).color(C.text_faint).single_line().pl(8.0));
    }
    if show_add { bar = bar.child(spacer()).child(add); }
    bar
}
