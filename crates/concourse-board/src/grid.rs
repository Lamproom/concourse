//! Spatial grids for Symbols/Emoji (8 columns) and All Apps (3 columns),
//! plus the glyph inspector shown beside the Symbols grid.

use bar_anchor::widgets::{clear, label};
use concourse_core::item::{Icon, Item, Key};
use concourse_core::rows;
use concourse_core::symbols::Symbol;
use gtk::prelude::*;
use gtk::{gdk, pango};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub const SYM_COLS: usize = 8;
pub const APP_COLS: usize = 3;

struct SymbolSlot {
    tile: gtk::Box,
    glyph: gtk::Label,
    last_glyph: String,
    last_tip: String,
    active: bool,
}

/// Pooled 8-column grid of square symbol/emoji tiles.
pub struct SymbolsGrid {
    root: gtk::Box,
    rows: Vec<gtk::Box>,
    slots: Vec<SymbolSlot>,
    active_len: Rc<Cell<usize>>,
    click: Rc<dyn Fn(usize, i32)>,
}

impl SymbolsGrid {
    pub fn new(click: impl Fn(usize, i32) + 'static) -> SymbolsGrid {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_visible(false);
        SymbolsGrid {
            root,
            rows: Vec::new(),
            slots: Vec::new(),
            active_len: Rc::new(Cell::new(0)),
            click: Rc::new(click),
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn tile(&self, i: usize) -> Option<gtk::Box> {
        (i < self.active_len.get())
            .then(|| self.slots.get(i).map(|s| s.tile.clone()))
            .flatten()
    }

    pub fn raw_tile(&self, i: usize) -> Option<gtk::Box> {
        self.slots.get(i).map(|s| s.tile.clone())
    }

    pub fn update(&mut self, items: &[Item]) {
        let needed_rows = items.len().div_ceil(SYM_COLS);
        while self.rows.len() < needed_rows {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 7);
            row.add_css_class("sym-row");
            row.set_homogeneous(true);
            for _ in 0..SYM_COLS {
                let idx = self.slots.len();
                let tile = gtk::Box::new(gtk::Orientation::Vertical, 0);
                tile.add_css_class("sym-tile");
                tile.set_halign(gtk::Align::Fill);
                tile.set_valign(gtk::Align::Fill);
                let g = label("", &["sglyph"]);
                g.set_xalign(0.5);
                g.set_yalign(0.5);
                g.set_hexpand(true);
                g.set_vexpand(true);
                g.set_halign(gtk::Align::Center);
                g.set_valign(gtk::Align::Center);
                tile.append(&g);
                let click_g = gtk::GestureClick::new();
                let click = self.click.clone();
                let active_len = self.active_len.clone();
                click_g.connect_released(move |_, presses, _, _| {
                    if idx < active_len.get() {
                        click(idx, presses);
                    }
                });
                tile.add_controller(click_g);
                row.append(&tile);
                self.slots.push(SymbolSlot {
                    tile,
                    glyph: g,
                    last_glyph: String::new(),
                    last_tip: String::new(),
                    active: true,
                });
            }
            self.root.append(&row);
            self.rows.push(row);
        }

        self.active_len.set(items.len());
        for (ri, row) in self.rows.iter().enumerate() {
            let visible = ri < needed_rows;
            row.set_visible(visible);
        }

        let filled_cells = needed_rows * SYM_COLS;
        for (i, slot) in self.slots.iter_mut().take(filled_cells).enumerate() {
            if let Some(it) = items.get(i) {
                if !slot.active {
                    slot.tile.add_css_class("sym-tile");
                    slot.tile.set_can_target(true);
                    slot.active = true;
                }
                let glyph_text: std::borrow::Cow<'_, str> = match &it.icon {
                    Icon::Auto => {
                        std::borrow::Cow::Owned(concourse_core::item::initials(&it.title))
                    }
                    Icon::Text(t, _) => std::borrow::Cow::Borrowed(t.as_ref()),
                    _ => std::borrow::Cow::Borrowed(it.title.as_str()),
                };
                if slot.last_glyph != glyph_text.as_ref() {
                    slot.glyph.set_text(&glyph_text);
                    slot.last_glyph.clear();
                    slot.last_glyph.push_str(&glyph_text);
                }
                if slot.last_tip != it.title {
                    slot.tile.set_tooltip_text(Some(&it.title));
                    slot.last_tip.clone_from(&it.title);
                }
            } else if slot.active {
                slot.tile.remove_css_class("sym-tile");
                slot.tile.remove_css_class("selected");
                slot.tile.set_can_target(false);
                slot.glyph.set_text("");
                slot.last_glyph.clear();
                slot.tile.set_tooltip_text(None);
                slot.last_tip.clear();
                slot.active = false;
            }
        }
    }
}

struct InspectorBtn {
    button: gtk::Button,
    label: gtk::Label,
    keycap: gtk::Label,
    key: Rc<Cell<Key>>,
    last_label: String,
    last_key: Option<Key>,
}

/// Persistent right-hand glyph inspector updated in place as selection moves.
pub struct SymbolInspector {
    root: gtk::Box,
    badge: gtk::Label,
    giant: gtk::Label,
    name: gtk::Label,
    cp: gtk::Label,
    kw: gtk::Label,
    btns: [InspectorBtn; 2],
    last_id: RefCell<String>,
    last_emoji: Cell<Option<bool>>,
}

impl SymbolInspector {
    pub fn new(on_act: impl Fn(Key) + 'static) -> SymbolInspector {
        let on_act: Rc<dyn Fn(Key)> = Rc::new(on_act);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.set_vexpand(true);

        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let badge = label("SYMBOL", &["pbadge"]);
        head.append(&badge);
        root.append(&head);

        let well = gtk::Box::new(gtk::Orientation::Vertical, 6);
        well.add_css_class("pwell");
        well.set_vexpand(true);
        well.set_valign(gtk::Align::Fill);

        let inner = gtk::Box::new(gtk::Orientation::Vertical, 6);
        inner.set_valign(gtk::Align::Center);
        inner.set_vexpand(true);
        inner.set_halign(gtk::Align::Center);

        let giant = label("", &["sym-giant"]);
        giant.set_xalign(0.5);
        giant.set_halign(gtk::Align::Center);
        inner.append(&giant);

        let name = label("", &["ptitle"]);
        name.set_xalign(0.5);
        name.set_justify(gtk::Justification::Center);
        name.set_wrap(true);
        name.set_halign(gtk::Align::Center);
        inner.append(&name);

        let cp = label("", &["pcode", "frost"]);
        cp.set_xalign(0.5);
        cp.set_halign(gtk::Align::Center);
        inner.append(&cp);

        let kw = label("", &["pk"]);
        kw.set_xalign(0.5);
        kw.set_justify(gtk::Justification::Center);
        kw.set_wrap(true);
        kw.set_wrap_mode(pango::WrapMode::WordChar);
        kw.set_lines(3);
        kw.set_ellipsize(pango::EllipsizeMode::End);
        kw.set_halign(gtk::Align::Center);
        inner.append(&kw);

        well.append(&inner);
        root.append(&well);

        let btns_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        btns_box.set_homogeneous(true);
        let make_btn = |primary: bool| {
            let button = gtk::Button::new();
            button.set_focusable(false);
            button.set_focus_on_click(false);
            button.add_css_class("pbtn");
            if primary {
                button.add_css_class("primary");
            }
            let b_in = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            b_in.set_halign(gtk::Align::Center);
            let lbl = label("", &["pbtn-label"]);
            let keycap = label("", &["kcap"]);
            b_in.append(&lbl);
            b_in.append(&keycap);
            button.set_child(Some(&b_in));
            let key = Rc::new(Cell::new(Key::Enter));
            let key_c = key.clone();
            let cb = on_act.clone();
            button.connect_clicked(move |_| cb(key_c.get()));
            btns_box.append(&button);
            InspectorBtn {
                button,
                label: lbl,
                keycap,
                key,
                last_label: String::new(),
                last_key: None,
            }
        };
        let b0 = make_btn(true);
        let b1 = make_btn(false);
        root.append(&btns_box);

        SymbolInspector {
            root,
            badge,
            giant,
            name,
            cp,
            kw,
            btns: [b0, b1],
            last_id: RefCell::new(String::new()),
            last_emoji: Cell::new(None),
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn update(&mut self, sym: &Symbol, item: &Item) {
        if *self.last_id.borrow() != item.id || self.last_emoji.get() != Some(sym.emoji) {
            if self.last_emoji.get() != Some(sym.emoji) {
                self.badge
                    .set_text(if sym.emoji { "EMOJI" } else { "SYMBOL" });
                self.last_emoji.set(Some(sym.emoji));
            }
            self.giant.set_text(&sym.text);
            self.name.set_text(&rows::capitalize(&sym.name));
            self.cp.set_text(&sym.codepoint());
            if sym.keywords.is_empty() {
                self.kw.set_visible(false);
            } else {
                self.kw.set_text(&sym.keywords);
                self.kw.set_visible(true);
            }
            *self.last_id.borrow_mut() = item.id.clone();
        }
        for (idx, slot) in self.btns.iter_mut().enumerate() {
            if let Some(act) = item.acts.get(idx) {
                slot.button.set_visible(true);
                if slot.last_label != act.label.as_ref() {
                    slot.label.set_text(&rows::capitalize(&act.label));
                    slot.last_label.clear();
                    slot.last_label.push_str(&act.label);
                }
                if slot.last_key != Some(act.key) {
                    slot.keycap.set_text(&act.key.label());
                    slot.key.set(act.key);
                    slot.last_key = Some(act.key);
                }
            } else {
                slot.button.set_visible(false);
            }
        }
    }
}

struct AppCardSlot {
    card: gtk::Box,
    icon_wrap: gtk::Box,
    text_box: gtk::Box,
    name: gtk::Label,
    sub: gtk::Label,
    last_title: String,
    last_sub: String,
    last_icon: Option<Icon>,
    active: bool,
}

/// Pooled 3-column grid of app cards.
pub struct AppsGrid {
    root: gtk::Box,
    rows: Vec<gtk::Box>,
    slots: Vec<AppCardSlot>,
    active_len: Rc<Cell<usize>>,
    click: Rc<dyn Fn(usize, bool, i32)>,
}

impl AppsGrid {
    pub fn new(click: impl Fn(usize, bool, i32) + 'static) -> AppsGrid {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_visible(false);
        AppsGrid {
            root,
            rows: Vec::new(),
            slots: Vec::new(),
            active_len: Rc::new(Cell::new(0)),
            click: Rc::new(click),
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn tile(&self, i: usize) -> Option<gtk::Box> {
        (i < self.active_len.get())
            .then(|| self.slots.get(i).map(|s| s.card.clone()))
            .flatten()
    }

    pub fn raw_tile(&self, i: usize) -> Option<gtk::Box> {
        self.slots.get(i).map(|s| s.card.clone())
    }

    pub fn update(&mut self, items: &[Item], icon_fn: impl Fn(&Icon, &str) -> gtk::Widget) {
        let needed_rows = items.len().div_ceil(APP_COLS);
        while self.rows.len() < needed_rows {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.add_css_class("app-row");
            row.set_homogeneous(true);
            for _ in 0..APP_COLS {
                let idx = self.slots.len();
                let card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                card.add_css_class("app-card");
                let icon_wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                icon_wrap.set_valign(gtk::Align::Center);
                card.append(&icon_wrap);
                let text_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
                text_box.set_hexpand(true);
                text_box.set_valign(gtk::Align::Center);
                let name = label("", &["name"]);
                name.set_ellipsize(pango::EllipsizeMode::End);
                text_box.append(&name);
                let sub = label("", &["sub"]);
                sub.set_ellipsize(pango::EllipsizeMode::End);
                text_box.append(&sub);
                card.append(&text_box);
                let click_g = gtk::GestureClick::new();
                let click = self.click.clone();
                let active_len = self.active_len.clone();
                click_g.connect_released(move |g, presses, _, _| {
                    if idx < active_len.get() {
                        let ctrl = g
                            .current_event_state()
                            .contains(gdk::ModifierType::CONTROL_MASK);
                        click(idx, ctrl, presses);
                    }
                });
                card.add_controller(click_g);
                row.append(&card);
                self.slots.push(AppCardSlot {
                    card,
                    icon_wrap,
                    text_box,
                    name,
                    sub,
                    last_title: String::new(),
                    last_sub: String::new(),
                    last_icon: None,
                    active: true,
                });
            }
            self.root.append(&row);
            self.rows.push(row);
        }

        self.active_len.set(items.len());
        for (ri, row) in self.rows.iter().enumerate() {
            let visible = ri < needed_rows;
            row.set_visible(visible);
        }

        let filled_cells = needed_rows * APP_COLS;
        for (i, slot) in self.slots.iter_mut().take(filled_cells).enumerate() {
            if let Some(it) = items.get(i) {
                if !slot.active {
                    slot.card.add_css_class("app-card");
                    slot.card.set_can_target(true);
                    slot.icon_wrap.set_visible(true);
                    slot.text_box.set_visible(true);
                    slot.active = true;
                }
                let icon_changed = slot.last_icon.as_ref() != Some(&it.icon)
                    || (matches!(it.icon, Icon::Auto) && slot.last_title != it.title);
                if icon_changed {
                    clear(&slot.icon_wrap);
                    slot.icon_wrap.append(&icon_fn(&it.icon, &it.title));
                    slot.last_icon = Some(it.icon.clone());
                }
                if slot.last_title != it.title {
                    slot.name.set_text(&it.title);
                    slot.last_title.clone_from(&it.title);
                }
                if it.sub.is_empty() {
                    slot.sub.set_visible(false);
                    slot.last_sub.clear();
                } else {
                    slot.sub.set_visible(true);
                    if slot.last_sub != it.sub {
                        slot.sub.set_text(&it.sub);
                        slot.last_sub.clone_from(&it.sub);
                    }
                }
            } else if slot.active {
                slot.card.remove_css_class("app-card");
                slot.card.remove_css_class("selected");
                slot.card.set_can_target(false);
                slot.icon_wrap.set_visible(false);
                slot.text_box.set_visible(false);
                slot.active = false;
            }
        }
    }
}
