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

/// What a screen of small tiles shows besides them: the machines over the
/// tiles, and each section's aside.
pub struct Head<'a> {
    pub asides: &'a [(String, String)],
    pub places: &'a [Place],
}

/// The tallest run bar, in pixels.
const BAR: f64 = 14.0;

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
        head: Option<Head>,
        click: impl Fn(usize, i32) + Clone + 'static,
    ) -> TileView {
        let sections: Vec<&Option<String>> = items.iter().map(|i| &i.section).collect();
        let rows = tiles::rows(&sections);
        let (typed, note) = (label("", &["typed"]), label("", &["note"]));
        // With a head the note sits by the machines, and the query box shows
        // what is typed.
        if let Some(h) = &head {
            into.append(&places(h.places, &note));
        }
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
                let aside = match (&head, s) {
                    (Some(h), Some(name)) => label(
                        h.asides
                            .iter()
                            .find(|(n, _)| n == name)
                            .map_or("", |(_, a)| a.as_str()),
                        &["note"],
                    ),
                    (Some(_), None) => label("", &[]),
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
            // On a screen with a head, a section that wraps keeps its last
            // row on the same grid as the rows over it.
            let wraps = sections.iter().filter(|x| ***x == s.cloned()).count() > tiles::COLUMNS;
            if head.is_some() && wraps {
                for _ in *n..tiles::COLUMNS {
                    row.append(&gtk::Box::new(gtk::Orientation::Vertical, 0));
                }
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

/// The line over a screen's tiles: each machine's lamp, name and what it
/// runs, and `note` at the right.
fn places(places: &[Place], note: &gtk::Label) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    b.add_css_class("places");
    for p in places {
        let one = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        one.add_css_class("place");
        one.append(&label("●", &["lamp", p.tone.class()]));
        one.append(&label(&p.name, &["pname"]));
        one.append(&label(&p.says, &["psays"]));
        b.append(&one);
    }
    note.set_hexpand(true);
    note.set_halign(gtk::Align::End);
    note.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    b.append(note);
    b
}

/// A small tile: a glyph, the name and a corner over its hint, the last
/// runs and a foot under it, and a line along the bottom while it runs.
fn small(it: &Item, name: &str, hint: &str, m: &TileMore) -> (gtk::Box, (gtk::Label, String)) {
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
    let (glyph, tone) = match &it.icon {
        Icon::Text(g, tone) => (g.as_str(), *tone),
        _ => ("•", Tone::Dim),
    };
    let ic = label(glyph, &["ic", tone.class()]);
    ic.set_xalign(0.5);
    top.append(&ic);
    let n = label(name, &["name"]);
    n.set_xalign(0.0);
    n.set_hexpand(true);
    n.set_ellipsize(gtk::pango::EllipsizeMode::End);
    top.append(&n);
    if let Some(k) = it.keys.first() {
        top.append(&label(k, &["key"]));
    } else if !m.corner.is_empty() {
        top.append(&label(&m.corner, &["corner"]));
    }
    body.append(&top);

    let mut classes = vec!["sub"];
    classes.extend(m.hint_tone.map(Tone::class));
    let h = label(hint, &classes);
    h.set_xalign(0.0);
    h.set_ellipsize(gtk::pango::EllipsizeMode::End);
    body.append(&h);

    let foot = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    foot.add_css_class("foot");
    let bars = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    bars.set_valign(gtk::Align::End);
    bars.set_size_request(-1, BAR as i32);
    for (height, ok) in &m.runs {
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        b.add_css_class("bar");
        b.add_css_class(if *ok { "go" } else { "stop" });
        b.set_size_request(4, (BAR * height).round().max(3.0) as i32);
        b.set_valign(gtk::Align::End);
        bars.append(&b);
    }
    foot.append(&bars);
    let mut classes = vec!["where"];
    classes.extend(m.foot_tone.map(Tone::class));
    let f = label(&m.foot, &classes);
    f.set_hexpand(true);
    f.set_xalign(1.0);
    f.set_valign(gtk::Align::End);
    f.set_ellipsize(gtk::pango::EllipsizeMode::End);
    foot.append(&f);
    body.append(&foot);
    t.append(&body);

    if let Some(p) = m.progress {
        let bar = gtk::ProgressBar::new();
        bar.add_css_class("line");
        match p {
            Progress::Part(f) => bar.set_fraction(f),
            Progress::Waiting => {
                bar.add_css_class("waiting");
                bar.set_fraction(0.0);
            }
        }
        t.append(&bar);
    }
    if !it.sub.is_empty() {
        t.set_tooltip_text(Some(&it.sub));
    }
    (t, (h, hint.to_string()))
}

fn tile(it: &Item) -> (gtk::Box, (gtk::Label, String)) {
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
