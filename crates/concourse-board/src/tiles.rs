//! The tile view, and Concourse's own icons drawn in their tone's color.
//! Nothing here moves once it is built: what is typed, what still runs and
//! which tile waits for a second press are said in places that are always
//! there.

use bar_anchor::widgets::label;
use concourse_core::art::{Art, GRID, LINE, SOFT};
use concourse_core::item::{Icon, Item, Progress, TileMore, Tone};
use concourse_core::tiles;
use concourse_core::yard::Place;
use gtk::prelude::*;
use gtk::{cairo, gsk};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

/// Under the armed tile's name, in place of its hint.
const AGAIN: &str = "Enter again";

type ArtLayers = (Option<gsk::Path>, Option<gsk::Path>, Option<gsk::Path>);

thread_local! {
    static ART_PATHS: RefCell<HashMap<Art, ArtLayers>> = RefCell::new(HashMap::new());
}

fn art_paths(art: Art) -> ArtLayers {
    ART_PATHS.with(|cell| {
        let mut map = cell.borrow_mut();
        map.entry(art)
            .or_insert_with(|| {
                let layers = art.layers();
                let parse = |d: &str| (!d.is_empty()).then(|| gsk::Path::parse(d).ok()).flatten();
                (parse(layers.soft), parse(layers.line), parse(layers.solid))
            })
            .clone()
    })
}

/// One of Concourse's icons, `size` pixels square, in the color CSS gives
/// `.glyph.<tone>`.
pub fn drawing(art: Art, tone: Tone, size: i32) -> gtk::DrawingArea {
    let a = gtk::DrawingArea::new();
    a.set_content_width(size);
    a.set_content_height(size);
    a.set_halign(gtk::Align::Center);
    a.set_valign(gtk::Align::Center);
    a.add_css_class("glyph");
    a.add_css_class(tone.class());
    let (soft, line, solid) = art_paths(art);
    a.set_draw_func(move |a, cr, w, h| {
        let side = w.min(h) as f64;
        let c = a.color();
        let paint = |alpha: f64| {
            cr.set_source_rgba(
                c.red().into(),
                c.green().into(),
                c.blue().into(),
                c.alpha() as f64 * alpha,
            )
        };
        cr.translate((w as f64 - side) / 2.0, (h as f64 - side) / 2.0);
        cr.scale(side / GRID, side / GRID);
        cr.set_line_width(LINE);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        for (p, alpha, fill) in [
            (&soft, SOFT, true),
            (&line, 1.0, false),
            (&solid, 1.0, true),
        ] {
            let Some(p) = p else { continue };
            cr.new_path();
            p.to_cairo(cr);
            paint(alpha);
            // A failed stroke leaves a gap in one icon; there is no one to tell.
            let _ = if fill { cr.fill() } else { cr.stroke() };
        }
    });
    a
}

/// What the headings say besides their names.
pub struct Said<'a> {
    /// What is typed.
    pub typed: &'a str,
    /// At the last section: what still runs, or what a second press does.
    pub note: &'a str,
    pub note_tone: Tone,
    /// Tiles what is typed does not match.
    pub off: &'a [bool],
    /// The tile that waits for a second press.
    pub armed: Option<usize>,
}

/// What a screen of small tiles shows besides them: the machines over the
/// tiles, and each section's aside.
pub struct Head<'a> {
    pub asides: &'a [(String, String)],
    pub places: &'a [Place],
}

/// The tallest run bar, in pixels.
const BAR: f64 = 18.0;

struct PlaceSlot {
    lamp: gtk::Label,
    name: gtk::Label,
    says: gtk::Label,
    last_tone: Tone,
    last_name: String,
    last_says: String,
}

enum TileSlot {
    Small {
        root: gtk::Box,
        edge: Option<Tone>,
        ic: gtk::Label,
        ic_text: String,
        ic_tone: Tone,
        name: gtk::Label,
        name_text: String,
        badge: Option<gtk::Label>,
        badge_text: String,
        badge_is_key: bool,
        hint: gtk::Label,
        hint_text: String,
        hint_tone: Option<Tone>,
        runs_box: gtk::Box,
        last_runs: Vec<(f64, bool)>,
        foot: gtk::Label,
        foot_text: String,
        foot_tone: Option<Tone>,
        progress: gtk::ProgressBar,
        last_progress: Option<Progress>,
        tooltip: String,
    },
    Simple {
        root: gtk::Box,
        name: gtk::Label,
        name_text: String,
        hint: gtk::Label,
        hint_text: String,
        tooltip: String,
    },
}

impl TileSlot {
    fn root(&self) -> &gtk::Box {
        match self {
            TileSlot::Small { root, .. } | TileSlot::Simple { root, .. } => root,
        }
    }

    fn hint_widget(&self) -> (&gtk::Label, &str) {
        match self {
            TileSlot::Small {
                hint, hint_text, ..
            }
            | TileSlot::Simple {
                hint, hint_text, ..
            } => (hint, hint_text.as_str()),
        }
    }
}

pub struct TileView {
    /// How many tiles each row holds, for the arrow keys.
    pub rows: Vec<usize>,
    pub tiles: Vec<gtk::Box>,
    slots: Vec<TileSlot>,
    topology: Vec<(String, Option<std::borrow::Cow<'static, str>>, bool)>,
    place_slots: Vec<PlaceSlot>,
    aside_slots: Vec<(String, gtk::Label, String)>,
    typed: gtk::Label,
    note: gtk::Label,
    last_typed: RefCell<String>,
    last_note: RefCell<String>,
    last_note_tone: Cell<Option<Tone>>,
    last_off: RefCell<Vec<bool>>,
    last_armed: Cell<Option<usize>>,
}

fn heading(name: &str, aside: &gtk::Label) -> gtk::Box {
    let h = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    h.add_css_class("heading");
    h.append(&label(&name.to_uppercase(), &["section"]));
    aside.set_hexpand(true);
    aside.set_halign(gtk::Align::End);
    aside.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    h.append(aside);
    h
}

fn is_small_tile(it: &Item) -> bool {
    it.tile.as_ref().is_some_and(|t| t.more.is_some())
}

impl TileView {
    /// Builds the tiles of `items` into `into`. `click` runs with the tile
    /// and how many quick clicks in a row this is.
    pub fn new(
        items: &[Item],
        into: &gtk::Box,
        head: Option<Head>,
        click: impl Fn(usize, i32) + Clone + 'static,
    ) -> TileView {
        let sections: Vec<Option<&str>> = items.iter().map(|i| i.section.as_deref()).collect();
        let mut section_counts: HashMap<Option<&str>, usize> = HashMap::new();
        for &sec in &sections {
            *section_counts.entry(sec).or_insert(0) += 1;
        }
        let rows = tiles::rows(&sections);
        let (typed, note) = (label("", &["typed"]), label("", &["note"]));
        let mut place_slots = Vec::new();
        // With a head the note sits by the machines, and the query box shows
        // what is typed.
        if let Some(h) = &head {
            let (p_box, ps) = places(h.places, &note);
            place_slots = ps;
            into.append(&p_box);
        }
        let (mut widgets, mut slots) = (
            Vec::with_capacity(items.len()),
            Vec::with_capacity(items.len()),
        );
        let mut aside_slots = Vec::new();
        let last = items.last().and_then(|i| i.section.as_ref());
        let mut section = None;
        let mut at = 0;
        for n in &rows {
            let s = items[at].section.as_ref();
            if s != section {
                let first = section.is_none();
                section = s;
                // What is typed shows over the first tiles, the note over
                // the last.
                let aside = match (&head, s) {
                    (Some(h), Some(name)) => {
                        let initial = h
                            .asides
                            .iter()
                            .find(|(n, _)| n == name)
                            .map_or("", |(_, a)| a.as_str());
                        let l = label(initial, &["note"]);
                        aside_slots.push((name.to_string(), l.clone(), initial.to_string()));
                        l
                    }
                    (Some(_), None) => label("", &[]),
                    _ if s == last => note.clone(),
                    _ if first => typed.clone(),
                    _ => label("", &[]),
                };
                into.append(&heading(s.map_or("", |v| v.as_ref()), &aside));
            }
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class("tiles");
            row.set_homogeneous(true);
            for (i, it) in items.iter().enumerate().skip(at).take(*n) {
                let slot = tile(it);
                let root = slot.root().clone();
                let g = gtk::GestureClick::new();
                let click = click.clone();
                g.connect_released(move |_, presses, _, _| click(i, presses));
                root.add_controller(g);
                row.append(&root);
                widgets.push(root);
                slots.push(slot);
            }
            // On a screen with a head, a section that wraps keeps its last
            // row on the same grid as the rows over it.
            let wraps = section_counts
                .get(&s.map(|v| v.as_ref()))
                .copied()
                .unwrap_or(0)
                > tiles::COLUMNS;
            if head.is_some() && wraps {
                for _ in *n..tiles::COLUMNS {
                    row.append(&gtk::Box::new(gtk::Orientation::Vertical, 0));
                }
            }
            into.append(&row);
            at += n;
        }
        let topology = items
            .iter()
            .map(|it| (it.id.clone(), it.section.clone(), is_small_tile(it)))
            .collect();
        TileView {
            rows,
            tiles: widgets,
            slots,
            topology,
            place_slots,
            aside_slots,
            typed,
            note,
            last_typed: RefCell::new(String::new()),
            last_note: RefCell::new(String::new()),
            last_note_tone: Cell::new(None),
            last_off: RefCell::new(Vec::new()),
            last_armed: Cell::new(None),
        }
    }

    /// Updates changed tile labels, progress bars, run bars, places, and asides
    /// in place when the topology matches. Returns `false` if a full rebuild is
    /// required.
    pub fn try_update(&mut self, items: &[Item], head: Option<Head>) -> bool {
        if items.len() != self.topology.len() {
            return false;
        }
        for (it, (id, sec, was_small)) in items.iter().zip(&self.topology) {
            if &it.id != id || &it.section != sec || is_small_tile(it) != *was_small {
                return false;
            }
        }
        match &head {
            Some(h) => {
                if h.places.len() != self.place_slots.len()
                    || h.asides.len() != self.aside_slots.len()
                {
                    return false;
                }
                for (name, _, _) in &self.aside_slots {
                    if !h.asides.iter().any(|(n, _)| n == name) {
                        return false;
                    }
                }
            }
            None => {
                if !self.place_slots.is_empty() || !self.aside_slots.is_empty() {
                    return false;
                }
            }
        }

        if let Some(h) = &head {
            for (slot, p) in self.place_slots.iter_mut().zip(h.places) {
                if slot.last_tone != p.tone {
                    slot.lamp.set_css_classes(&["lamp", p.tone.class()]);
                    slot.last_tone = p.tone;
                }
                if slot.last_name != p.name {
                    slot.name.set_text(&p.name);
                    slot.last_name.clone_from(&p.name);
                }
                if slot.last_says != p.says {
                    slot.says.set_text(&p.says);
                    slot.last_says.clone_from(&p.says);
                }
            }
            for (name, lbl, last) in &mut self.aside_slots {
                if let Some((_, next)) = h.asides.iter().find(|(n, _)| n == name)
                    && last != next
                {
                    lbl.set_text(next);
                    last.clone_from(next);
                }
            }
        }

        let armed = self.last_armed.get();
        for (i, (slot, it)) in self.slots.iter_mut().zip(items).enumerate() {
            let is_armed = armed == Some(i);
            match slot {
                TileSlot::Small {
                    root,
                    edge,
                    ic,
                    ic_text,
                    ic_tone,
                    name,
                    name_text,
                    badge,
                    badge_text,
                    badge_is_key,
                    hint,
                    hint_text,
                    hint_tone,
                    runs_box,
                    last_runs,
                    foot,
                    foot_text,
                    foot_tone,
                    progress,
                    last_progress,
                    tooltip,
                } => {
                    let Some(tl) = it.tile.as_ref() else {
                        return false;
                    };
                    let Some(m) = tl.more.as_ref() else {
                        return false;
                    };
                    if *edge != m.edge {
                        if let Some(old) = *edge {
                            root.remove_css_class(old.class());
                        }
                        if let Some(new) = m.edge {
                            root.add_css_class(new.class());
                        }
                        *edge = m.edge;
                    }
                    let (new_glyph, new_tone): (std::borrow::Cow<'_, str>, Tone) = match &it.icon {
                        Icon::Auto => (
                            std::borrow::Cow::Owned(concourse_core::item::initials(&it.title)),
                            Tone::Fg,
                        ),
                        Icon::Text(g, tone) => (std::borrow::Cow::Borrowed(g.as_ref()), *tone),
                        _ => (std::borrow::Cow::Borrowed("•"), Tone::Dim),
                    };
                    if ic_text.as_str() != new_glyph.as_ref() {
                        ic.set_text(&new_glyph);
                        ic_text.clear();
                        ic_text.push_str(&new_glyph);
                    }
                    if *ic_tone != new_tone {
                        ic.set_css_classes(&["ic", new_tone.class()]);
                        *ic_tone = new_tone;
                    }
                    if name_text != &tl.name {
                        name.set_text(&tl.name);
                        name_text.clone_from(&tl.name);
                    }
                    let (next_badge, next_is_key) = if let Some(k) = it.keys.first() {
                        (k.as_str(), true)
                    } else if !m.corner.is_empty() {
                        (m.corner.as_str(), false)
                    } else {
                        ("", false)
                    };
                    if let Some(b) = badge {
                        if next_badge.is_empty() {
                            b.set_visible(false);
                            badge_text.clear();
                        } else {
                            b.set_visible(true);
                            if badge_text != next_badge {
                                b.set_text(next_badge);
                                badge_text.clear();
                                badge_text.push_str(next_badge);
                            }
                            if *badge_is_key != next_is_key {
                                b.set_css_classes(&[if next_is_key { "key" } else { "corner" }]);
                                *badge_is_key = next_is_key;
                            }
                        }
                    }
                    if hint_text != &tl.hint {
                        hint_text.clone_from(&tl.hint);
                        if !is_armed {
                            hint.set_text(&tl.hint);
                        }
                    }
                    if *hint_tone != m.hint_tone {
                        if let Some(old) = *hint_tone {
                            hint.remove_css_class(old.class());
                        }
                        if let Some(new) = m.hint_tone {
                            hint.add_css_class(new.class());
                        }
                        *hint_tone = m.hint_tone;
                    }
                    if *last_runs != m.runs {
                        rebuild_runs(runs_box, &m.runs);
                        last_runs.clone_from(&m.runs);
                    }
                    if foot_text != &m.foot {
                        foot.set_text(&m.foot);
                        foot_text.clone_from(&m.foot);
                    }
                    if *foot_tone != m.foot_tone {
                        if let Some(old) = *foot_tone {
                            foot.remove_css_class(old.class());
                        }
                        if let Some(new) = m.foot_tone {
                            foot.add_css_class(new.class());
                        }
                        *foot_tone = m.foot_tone;
                    }
                    if *last_progress != m.progress {
                        apply_progress(progress, m.progress);
                        *last_progress = m.progress;
                    }
                    if tooltip != &it.sub {
                        root.set_tooltip_text((!it.sub.is_empty()).then_some(it.sub.as_str()));
                        tooltip.clone_from(&it.sub);
                    }
                }
                TileSlot::Simple {
                    root,
                    name,
                    name_text,
                    hint,
                    hint_text,
                    tooltip,
                } => {
                    let (new_name, new_hint) = match &it.tile {
                        Some(t) => (t.name.as_str(), t.hint.as_str()),
                        None => (it.title.as_str(), it.sub.as_str()),
                    };
                    if name_text != new_name {
                        name.set_text(new_name);
                        name_text.clear();
                        name_text.push_str(new_name);
                    }
                    if hint_text != new_hint {
                        hint_text.clear();
                        hint_text.push_str(new_hint);
                        if !is_armed {
                            hint.set_text(new_hint);
                        }
                    }
                    if tooltip != &it.sub {
                        root.set_tooltip_text((!it.sub.is_empty()).then_some(it.sub.as_str()));
                        tooltip.clone_from(&it.sub);
                    }
                }
            }
        }
        true
    }

    pub fn say(&self, s: &Said) {
        if *self.last_typed.borrow() != s.typed {
            self.typed.set_text(s.typed);
            *self.last_typed.borrow_mut() = s.typed.to_string();
        }
        if *self.last_note.borrow() != s.note {
            self.note.set_text(s.note);
            *self.last_note.borrow_mut() = s.note.to_string();
        }
        if self.last_note_tone.get() != Some(s.note_tone) {
            self.note.set_css_classes(&["note", s.note_tone.class()]);
            self.last_note_tone.set(Some(s.note_tone));
        }
        let prev_armed = self.last_armed.replace(s.armed);
        if prev_armed.is_some() != s.armed.is_some() {
            // Busy machines may not squeeze out what a second press does.
            let room = if s.armed.is_some() { 36 } else { -1 };
            self.note.set_width_chars(room);
        }
        let mut last_off = self.last_off.borrow_mut();
        let same_len = last_off.len() == self.slots.len();
        for (i, slot) in self.slots.iter().enumerate() {
            let root = slot.root();
            let is_off = s.off.get(i).copied().unwrap_or(false);
            if !same_len || last_off[i] != is_off {
                class(root, "off", is_off);
            }
            let was_armed = prev_armed == Some(i);
            let armed = s.armed == Some(i);
            if was_armed != armed {
                class(root, "armed", armed);
                let (l, hint) = slot.hint_widget();
                l.set_text(if armed { AGAIN } else { hint });
            }
        }
        if !same_len || last_off.as_slice() != s.off {
            last_off.clear();
            last_off.extend((0..self.slots.len()).map(|i| s.off.get(i).copied().unwrap_or(false)));
        }
    }
}

fn class(w: &gtk::Box, name: &str, on: bool) {
    if on {
        w.add_css_class(name);
    } else {
        w.remove_css_class(name);
    }
}

/// The line over a screen's tiles: each machine's lamp, name and what it
/// runs, and `note` at the right.
fn places(places: &[Place], note: &gtk::Label) -> (gtk::Box, Vec<PlaceSlot>) {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    b.add_css_class("places");
    let mut slots = Vec::with_capacity(places.len());
    for p in places {
        let one = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        one.add_css_class("place");
        let lamp = label("●", &["lamp", p.tone.class()]);
        let name = label(&p.name, &["pname"]);
        let says = label(&p.says, &["psays"]);
        // Many machines shorten these: the line must not widen the tiles.
        says.set_ellipsize(gtk::pango::EllipsizeMode::End);
        one.append(&lamp);
        one.append(&name);
        one.append(&says);
        b.append(&one);
        slots.push(PlaceSlot {
            lamp,
            name,
            says,
            last_tone: p.tone,
            last_name: p.name.clone(),
            last_says: p.says.clone(),
        });
    }
    note.set_hexpand(true);
    note.set_halign(gtk::Align::End);
    note.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    b.append(note);
    (b, slots)
}

fn rebuild_runs(bars: &gtk::Box, runs: &[(f64, bool)]) {
    bar_anchor::widgets::clear(bars);
    for (height, ok) in runs {
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        b.add_css_class("bar");
        b.add_css_class(if *ok { "go" } else { "stop" });
        b.set_size_request(5, (BAR * height).round().max(4.0) as i32);
        b.set_valign(gtk::Align::End);
        bars.append(&b);
    }
}

fn apply_progress(bar: &gtk::ProgressBar, p: Option<Progress>) {
    match p {
        Some(Progress::Part(f)) => {
            bar.remove_css_class("waiting");
            bar.set_fraction(f);
            bar.set_visible(true);
        }
        Some(Progress::Waiting) => {
            bar.add_css_class("waiting");
            bar.set_fraction(0.0);
            bar.set_visible(true);
        }
        None => {
            bar.remove_css_class("waiting");
            bar.set_visible(false);
        }
    }
}

/// A small tile: a glyph, the name and a corner over its hint, the last
/// runs and a foot under it, and a line along the bottom while it runs.
fn small(it: &Item, name: &str, hint: &str, m: &TileMore) -> TileSlot {
    let t = gtk::Box::new(gtk::Orientation::Vertical, 0);
    t.add_css_class("tile");
    t.add_css_class("task");
    if let Some(e) = m.edge {
        t.add_css_class(e.class());
    }
    t.set_overflow(gtk::Overflow::Hidden);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 3);
    body.add_css_class("body");
    body.set_vexpand(true);

    let top = gtk::Box::new(gtk::Orientation::Horizontal, 7);
    let (glyph, tone): (std::borrow::Cow<'_, str>, Tone) = match &it.icon {
        Icon::Auto => (
            std::borrow::Cow::Owned(concourse_core::item::initials(&it.title)),
            Tone::Fg,
        ),
        Icon::Text(g, tone) => (std::borrow::Cow::Borrowed(g.as_ref()), *tone),
        _ => (std::borrow::Cow::Borrowed("•"), Tone::Dim),
    };
    let ic = label(&glyph, &["ic", tone.class()]);
    ic.set_xalign(0.5);
    top.append(&ic);
    let n = label(name, &["name"]);
    n.set_xalign(0.0);
    n.set_hexpand(true);
    n.set_ellipsize(gtk::pango::EllipsizeMode::End);
    top.append(&n);
    let (badge_text, badge_is_key) = if let Some(k) = it.keys.first() {
        (k.to_string(), true)
    } else if !m.corner.is_empty() {
        (m.corner.clone(), false)
    } else {
        (String::new(), false)
    };
    let badge_lbl = label(&badge_text, &[if badge_is_key { "key" } else { "corner" }]);
    badge_lbl.set_visible(!badge_text.is_empty());
    top.append(&badge_lbl);
    body.append(&top);

    let mut classes = vec!["sub"];
    classes.extend(m.hint_tone.map(Tone::class));
    let h = label(hint, &classes);
    h.set_xalign(0.0);
    h.set_ellipsize(gtk::pango::EllipsizeMode::End);
    body.append(&h);

    let foot_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    foot_box.add_css_class("foot");
    let bars = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    bars.set_valign(gtk::Align::End);
    bars.set_size_request(-1, BAR as i32);
    rebuild_runs(&bars, &m.runs);
    foot_box.append(&bars);
    let mut classes = vec!["where"];
    classes.extend(m.foot_tone.map(Tone::class));
    let f = label(&m.foot, &classes);
    f.set_hexpand(true);
    f.set_xalign(1.0);
    f.set_valign(gtk::Align::End);
    f.set_ellipsize(gtk::pango::EllipsizeMode::End);
    foot_box.append(&f);
    body.append(&foot_box);
    t.append(&body);

    let bar = gtk::ProgressBar::new();
    bar.add_css_class("line");
    apply_progress(&bar, m.progress);
    t.append(&bar);

    if !it.sub.is_empty() {
        t.set_tooltip_text(Some(&it.sub));
    }
    TileSlot::Small {
        root: t,
        edge: m.edge,
        ic,
        ic_text: glyph.into_owned(),
        ic_tone: tone,
        name: n,
        name_text: name.to_string(),
        badge: Some(badge_lbl),
        badge_text,
        badge_is_key,
        hint: h,
        hint_text: hint.to_string(),
        hint_tone: m.hint_tone,
        runs_box: bars,
        last_runs: m.runs.clone(),
        foot: f,
        foot_text: m.foot.clone(),
        foot_tone: m.foot_tone,
        progress: bar,
        last_progress: m.progress,
        tooltip: it.sub.clone(),
    }
}

fn tile(it: &Item) -> TileSlot {
    if let Some(tl) = &it.tile
        && let Some(m) = &tl.more
    {
        return small(it, &tl.name, &tl.hint, m);
    }
    let t = gtk::Box::new(gtk::Orientation::Vertical, 2);
    t.add_css_class("tile");
    let (name, hint) = match &it.tile {
        Some(t) => (t.name.as_str(), t.hint.as_str()),
        None => (it.title.as_str(), it.sub.as_str()),
    };
    if let Icon::Drawn(art, tone) = it.icon {
        t.append(&drawing(art, tone, 48));
    }
    let centered = |text: &str, class: &str| {
        let l = label(text, &[class]);
        l.set_xalign(0.5);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        l
    };
    let n = centered(name, "name");
    t.append(&n);
    let h = centered(hint, "sub");
    t.append(&h);
    if !it.sub.is_empty() {
        t.set_tooltip_text(Some(&it.sub));
    }
    TileSlot::Simple {
        root: t,
        name: n,
        name_text: name.to_string(),
        hint: h,
        hint_text: hint.to_string(),
        tooltip: it.sub.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gtk_reads_every_path() {
        for a in Art::ALL {
            let l = a.layers();
            for d in [l.soft, l.line, l.solid] {
                assert!(d.is_empty() || gsk::Path::parse(d).is_ok(), "{a:?}: {d}");
            }
        }
    }
}
