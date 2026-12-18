//! The tile view, and Concourse's own icons drawn in their tone's color.
//! Nothing here moves once it is built: what is typed, what still runs and
//! which tile waits for a second press are said in places that are always
//! there.

use bar_anchor::widgets::label;
use concourse_core::art::{Art, GRID, LINE, SOFT};
use concourse_core::item::{Icon, Item, Tone};
use concourse_core::tiles;
use gtk::prelude::*;
use gtk::{cairo, gsk};

/// Under the armed tile's name, in place of its hint.
const AGAIN: &str = "Enter again";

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
    let layers = art.layers();
    let path = |d: &str| (!d.is_empty()).then(|| gsk::Path::parse(d).ok()).flatten();
    let (soft, line, solid) = (path(layers.soft), path(layers.line), path(layers.solid));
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

pub struct TileView {
    /// How many tiles each row holds, for the arrow keys.
    pub rows: Vec<usize>,
    pub tiles: Vec<gtk::Box>,
    hints: Vec<(gtk::Label, String)>,
    typed: gtk::Label,
    note: gtk::Label,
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

impl TileView {
    /// Builds the tiles of `items` into `into`. `click` runs with the tile
    /// and how many quick clicks in a row this is.
    pub fn new(
        items: &[Item],
        into: &gtk::Box,
        click: impl Fn(usize, i32) + Clone + 'static,
    ) -> TileView {
        let sections: Vec<&Option<String>> = items.iter().map(|i| &i.section).collect();
        let rows = tiles::rows(&sections);
        let (typed, note) = (label("", &["typed"]), label("", &["note"]));
        let (mut widgets, mut hints) = (vec![], vec![]);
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
                let aside = match s {
                    _ if s == last => note.clone(),
                    _ if first => typed.clone(),
                    _ => label("", &[]),
                };
                into.append(&heading(s.map_or("", String::as_str), &aside));
            }
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class("tiles");
            row.set_homogeneous(true);
            for (i, it) in items.iter().enumerate().skip(at).take(*n) {
                let (tile, hint) = tile(it);
                let g = gtk::GestureClick::new();
                let click = click.clone();
                g.connect_released(move |_, presses, _, _| click(i, presses));
                tile.add_controller(g);
                row.append(&tile);
                widgets.push(tile);
                hints.push(hint);
            }
            into.append(&row);
            at += n;
        }
        TileView {
            rows,
            tiles: widgets,
            hints,
            typed,
            note,
        }
    }

    pub fn say(&self, s: &Said) {
        self.typed.set_text(s.typed);
        self.note.set_text(s.note);
        self.note.set_css_classes(&["note", s.note_tone.class()]);
        for (i, t) in self.tiles.iter().enumerate() {
            let armed = s.armed == Some(i);
            class(t, "off", s.off.get(i).copied().unwrap_or(false));
            class(t, "armed", armed);
            let (l, hint) = &self.hints[i];
            l.set_text(if armed { AGAIN } else { hint });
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

fn tile(it: &Item) -> (gtk::Box, (gtk::Label, String)) {
    let t = gtk::Box::new(gtk::Orientation::Vertical, 2);
    t.add_css_class("tile");
    let (name, hint) = match &it.tile {
        Some(t) => (t.name.as_str(), t.hint.as_str()),
        None => (it.title.as_str(), it.sub.as_str()),
    };
    if let Icon::Drawn(art, tone) = it.icon {
        t.append(&drawing(art, tone, 38));
    }
    let centered = |text: &str, class: &str| {
        let l = label(text, &[class]);
        l.set_xalign(0.5);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        l
    };
    t.append(&centered(name, "name"));
    let h = centered(hint, "sub");
    t.append(&h);
    if !it.sub.is_empty() {
        t.set_tooltip_text(Some(&it.sub));
    }
    (t, (h, hint.to_string()))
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
