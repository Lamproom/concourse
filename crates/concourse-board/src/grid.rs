//! Spatial grids for Symbols/Emoji (8 columns) and All Apps (3 columns),
//! plus the glyph inspector shown beside the Symbols grid.

use bar_anchor::widgets::{clear, label};
use concourse_core::item::{Icon, Item, Key};
use concourse_core::rows;
use concourse_core::symbols::Symbol;
use gtk::prelude::*;
use gtk::{gdk, pango};

pub const SYM_COLS: usize = 8;
pub const APP_COLS: usize = 3;

/// Builds an 8-column grid of square symbol/emoji tiles into `into`.
pub fn symbols_grid(
    items: &[Item],
    into: &gtk::Box,
    click: impl Fn(usize, i32) + Clone + 'static,
) -> Vec<gtk::Box> {
    let mut widgets = Vec::with_capacity(items.len());
    let mut at = 0;
    while at < items.len() {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        row.add_css_class("sym-row");
        row.set_homogeneous(true);
        let end = (at + SYM_COLS).min(items.len());
        for (i, it) in items.iter().enumerate().take(end).skip(at) {
            let tile = gtk::Box::new(gtk::Orientation::Vertical, 0);
            tile.add_css_class("sym-tile");
            tile.set_halign(gtk::Align::Fill);
            tile.set_valign(gtk::Align::Fill);
            let glyph_text = match &it.icon {
                Icon::Text(t, _) => t.as_str(),
                _ => it.title.as_str(),
            };
            let g = label(glyph_text, &["sglyph"]);
            g.set_xalign(0.5);
            g.set_yalign(0.5);
            g.set_hexpand(true);
            g.set_vexpand(true);
            g.set_halign(gtk::Align::Center);
            g.set_valign(gtk::Align::Center);
            tile.append(&g);
            tile.set_tooltip_text(Some(&it.title));
            let click_g = gtk::GestureClick::new();
            let click = click.clone();
            click_g.connect_released(move |_, presses, _, _| click(i, presses));
            tile.add_controller(click_g);
            row.append(&tile);
            widgets.push(tile);
        }
        // Keep the final row on the same 8-column grid.
        for _ in end..(at + SYM_COLS) {
            row.append(&gtk::Box::new(gtk::Orientation::Vertical, 0));
        }
        into.append(&row);
        at = end;
    }
    widgets
}

/// Renders the right-hand glyph inspector for the selected symbol.
pub fn symbol_inspector(
    into: &gtk::Box,
    sym: &Symbol,
    item: &Item,
    on_act: impl Fn(Key) + Clone + 'static,
) {
    clear(into);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let badge = label(if sym.emoji { "EMOJI" } else { "SYMBOL" }, &["pbadge"]);
    head.append(&badge);
    into.append(&head);

    let well = gtk::Box::new(gtk::Orientation::Vertical, 6);
    well.add_css_class("pwell");
    well.set_vexpand(true);
    well.set_valign(gtk::Align::Fill);

    let inner = gtk::Box::new(gtk::Orientation::Vertical, 6);
    inner.set_valign(gtk::Align::Center);
    inner.set_vexpand(true);
    inner.set_halign(gtk::Align::Center);

    let giant = label(&sym.text, &["sym-giant"]);
    giant.set_xalign(0.5);
    giant.set_halign(gtk::Align::Center);
    inner.append(&giant);

    let name = label(&rows::capitalize(&sym.name), &["ptitle"]);
    name.set_xalign(0.5);
    name.set_justify(gtk::Justification::Center);
    name.set_wrap(true);
    name.set_halign(gtk::Align::Center);
    inner.append(&name);

    let cp = label(&sym.codepoint(), &["pcode", "frost"]);
    cp.set_xalign(0.5);
    cp.set_halign(gtk::Align::Center);
    inner.append(&cp);

    if !sym.keywords.is_empty() {
        let kw = label(&sym.keywords, &["pk"]);
        kw.set_xalign(0.5);
        kw.set_justify(gtk::Justification::Center);
        kw.set_wrap(true);
        kw.set_wrap_mode(pango::WrapMode::WordChar);
        kw.set_lines(3);
        kw.set_ellipsize(pango::EllipsizeMode::End);
        kw.set_halign(gtk::Align::Center);
        inner.append(&kw);
    }
    well.append(&inner);
    into.append(&well);

    let btns = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    btns.set_homogeneous(true);
    for (idx, act) in item.acts.iter().take(2).enumerate() {
        let b = gtk::Button::new();
        b.set_focusable(false);
        b.set_focus_on_click(false);
        b.add_css_class("pbtn");
        if idx == 0 {
            b.add_css_class("primary");
        }
        let b_in = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        b_in.set_halign(gtk::Align::Center);
        b_in.append(&label(&rows::capitalize(&act.label), &["pbtn-label"]));
        b_in.append(&label(&act.key.label(), &["kcap"]));
        b.set_child(Some(&b_in));
        let k = act.key;
        let on_act = on_act.clone();
        b.connect_clicked(move |_| on_act(k));
        btns.append(&b);
    }
    into.append(&btns);
}

/// Builds a 3-column grid of app cards into `into`.
pub fn apps_grid(
    items: &[Item],
    into: &gtk::Box,
    icon_fn: impl Fn(&Icon) -> gtk::Widget,
    click: impl Fn(usize, bool, i32) + Clone + 'static,
) -> Vec<gtk::Box> {
    let mut widgets = Vec::with_capacity(items.len());
    let mut at = 0;
    while at < items.len() {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("app-row");
        row.set_homogeneous(true);
        let end = (at + APP_COLS).min(items.len());
        for (i, it) in items.iter().enumerate().take(end).skip(at) {
            let card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            card.add_css_class("app-card");
            card.append(&icon_fn(&it.icon));
            let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
            text.set_hexpand(true);
            text.set_valign(gtk::Align::Center);
            let name = label(&it.title, &["name"]);
            name.set_ellipsize(pango::EllipsizeMode::End);
            text.append(&name);
            if !it.sub.is_empty() {
                let sub = label(&it.sub, &["sub"]);
                sub.set_ellipsize(pango::EllipsizeMode::End);
                text.append(&sub);
            }
            card.append(&text);
            let click_g = gtk::GestureClick::new();
            let click = click.clone();
            click_g.connect_released(move |g, presses, _, _| {
                let ctrl = g
                    .current_event_state()
                    .contains(gdk::ModifierType::CONTROL_MASK);
                click(i, ctrl, presses);
            });
            card.add_controller(click_g);
            row.append(&card);
            widgets.push(card);
        }
        for _ in end..(at + APP_COLS) {
            row.append(&gtk::Box::new(gtk::Orientation::Horizontal, 0));
        }
        into.append(&row);
        at = end;
    }
    widgets
}
