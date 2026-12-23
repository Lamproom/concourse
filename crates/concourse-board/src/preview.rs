//! Right-hand live preview and inspector pane for Clipboard, Files, Search,
//! Windows, Repos, Switchyard tasks, Binds, Waybill cards, and Notifications.

use bar_anchor::widgets::{clear, label};
use concourse_core::clip::{self, ClipKind, Entry, Store};
use concourse_core::item::{Item, Key, Source, Tone};
use concourse_core::lamps::{Card, Note, YardSummary, YardTask};
use concourse_core::paths;
use concourse_core::query::Mode;
use concourse_core::repos::Repo;
use concourse_core::rows;
use concourse_core::text;
use concourse_core::time;
use gtk::prelude::*;
use gtk::{gdk, pango};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_TEXT_CHARS: usize = 4000;
const MAX_TEXT_LINES: usize = 80;
const MAX_FILE_BYTES: u64 = 4096;
const MAX_FILE_LINES: usize = 26;
const PREVIEW_IMG_W: i32 = 408;
const PREVIEW_IMG_H: i32 = 260;

pub struct PreviewCtx<'a> {
    pub item: Option<&'a Item>,
    pub hidden: bool,
    pub empty_home: bool,
    pub now: f64,
    pub clip_entry: Option<&'a Entry>,
    pub yard_task: Option<&'a YardTask>,
    pub yard_summary: Option<&'a YardSummary>,
    pub repo: Option<&'a Repo>,
    pub repo_tasks: usize,
    pub repo_failed: bool,
    pub repo_cards: usize,
    pub card: Option<&'a Card>,
    pub note: Option<&'a Note>,
    pub workspace: i64,
}

pub struct Preview {
    root: gtk::Box,
    thumbs: RefCell<HashMap<PathBuf, Option<gdk::Texture>>>,
    revealed_hash: RefCell<Option<String>>,
}

/// Paints a rounded solid color swatch (used in list rows and the preview pane).
pub fn color_swatch(r: u8, g: u8, b: u8, width: i32, height: i32, radius: f64) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(width);
    area.set_content_height(height);
    area.set_halign(gtk::Align::Fill);
    area.set_valign(gtk::Align::Center);
    area.set_draw_func(move |_, cr, w, h| {
        let (wf, hf) = (w as f64, h as f64);
        let rad = radius.min(wf / 2.0).min(hf / 2.0);
        cr.new_path();
        cr.arc(wf - rad, rad, rad, -std::f64::consts::FRAC_PI_2, 0.0);
        cr.arc(wf - rad, hf - rad, rad, 0.0, std::f64::consts::FRAC_PI_2);
        cr.arc(
            rad,
            hf - rad,
            rad,
            std::f64::consts::FRAC_PI_2,
            std::f64::consts::PI,
        );
        cr.arc(
            rad,
            rad,
            rad,
            std::f64::consts::PI,
            3.0 * std::f64::consts::FRAC_PI_2,
        );
        cr.close_path();
        cr.set_source_rgb(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.20);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    });
    area
}

impl Preview {
    pub fn new() -> Preview {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.add_css_class("preview");
        root.set_size_request(440, -1);
        root.set_hexpand(false);
        root.set_vexpand(true);
        Preview {
            root,
            thumbs: RefCell::new(HashMap::new()),
            revealed_hash: RefCell::new(None),
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn reset(&self) {
        self.revealed_hash.borrow_mut().take();
    }

    pub fn show(
        &self,
        ctx: PreviewCtx<'_>,
        on_act: impl Fn(Key) + Clone + 'static,
        on_mode: impl Fn(Mode) + Clone + 'static,
        on_redraw: impl Fn() + Clone + 'static,
    ) {
        clear(&self.root);
        let Some(it) = ctx.item else {
            let msg = label("Select a row to inspect", &["pk"]);
            msg.set_valign(gtk::Align::Center);
            msg.set_vexpand(true);
            msg.set_halign(gtk::Align::Center);
            self.root.append(&msg);
            return;
        };

        // Clear secret reveal when moving away from that entry.
        if ctx.clip_entry.map(|e| e.hash.as_str()) != self.revealed_hash.borrow().as_deref() {
            self.revealed_hash.borrow_mut().take();
        }

        // Strict privacy guard: never touch blobs or real text while shared.
        if it.private && ctx.hidden {
            self.root
                .append(&head_row("PRIVATE", Some(Tone::Caution), ""));
            let well = gtk::Box::new(gtk::Orientation::Vertical, 8);
            well.add_css_class("pwell");
            well.set_vexpand(true);
            let title = label("Hidden while the screen is shared", &["ptitle"]);
            title.set_wrap(true);
            title.set_valign(gtk::Align::Center);
            well.append(&title);
            let desc = label(
                "Clipboard, window, and notification previews stay locked while capture is active.",
                &["pk"],
            );
            desc.set_wrap(true);
            well.append(&desc);
            self.root.append(&well);
            self.root.append(&action_buttons(it, on_act));
            return;
        }

        match it.source {
            Source::Clip => {
                if let Some(e) = ctx.clip_entry {
                    self.render_clip(e, it, ctx.now, on_redraw);
                } else {
                    self.render_fallback(it);
                }
            }
            Source::File => {
                if let Some(p) = it.id.strip_prefix("file:") {
                    self.render_file(Path::new(p), it);
                } else {
                    self.render_fallback(it);
                }
            }
            Source::Repo => self.render_repo(it, &ctx),
            Source::Task => self.render_yard(it, &ctx),
            Source::Bind => self.render_bind(it),
            Source::Card => self.render_card(it, ctx.card),
            Source::Calc => self.render_calc(it),
            Source::Window => self.render_window(it, ctx.workspace),
            Source::Note => self.render_note(it, ctx.note, ctx.now),
            _ => self.render_fallback(it),
        }

        if ctx.empty_home {
            self.root.append(&quick_prefixes(on_mode));
        }

        if !it.acts.is_empty() {
            self.root.append(&action_buttons(it, on_act));
        }
    }

    fn render_clip(&self, e: &Entry, it: &Item, now: f64, on_redraw: impl Fn() + 'static) {
        let store = Store::new(paths::clip_dir());
        let raw_text = (e.kind == clip::Kind::Text)
            .then(|| store.text(e))
            .flatten();
        let kind = clip::classify(e, raw_text.as_deref());
        let age = time::ago(e.at, now);

        let (badge, tone) = match kind {
            ClipKind::Image => ("PNG IMAGE", None),
            ClipKind::Color(..) => (
                if e.pinned { "COLOR · PINNED" } else { "COLOR" },
                e.pinned.then_some(Tone::Caution),
            ),
            ClipKind::Url => ("URL", Some(Tone::Frost)),
            ClipKind::Secret => ("SECRET · EXPIRES", Some(Tone::Caution)),
            ClipKind::Code => ("CODE / MULTILINE", Some(Tone::Go)),
            ClipKind::Text => (if e.pinned { "TEXT · PINNED" } else { "TEXT" }, None),
        };
        self.root.append(&head_row(badge, tone, &it.meta));

        match kind {
            ClipKind::Image => {
                let blob = store.blob(e);
                let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
                frame.add_css_class("preview-canvas");
                frame.set_vexpand(true);
                match self.load_image(&blob, PREVIEW_IMG_W, PREVIEW_IMG_H) {
                    Some(tex) => {
                        let pic = gtk::Picture::for_paintable(&tex);
                        pic.set_content_fit(gtk::ContentFit::Contain);
                        pic.set_can_shrink(true);
                        pic.set_hexpand(true);
                        pic.set_vexpand(true);
                        frame.append(&pic);
                    }
                    None => {
                        let missing = label("Image blob unavailable", &["pk"]);
                        missing.set_margin_top(24);
                        missing.set_margin_bottom(24);
                        missing.set_halign(gtk::Align::Center);
                        frame.append(&missing);
                    }
                }
                self.root.append(&frame);
                let dims = e
                    .dims
                    .map(|(w, h)| format!("{w} x {h}"))
                    .unwrap_or_else(|| "unknown".into());
                let src = if e.from.is_empty() {
                    "unknown"
                } else {
                    e.from.as_str()
                };
                self.root.append(&meta_grid(&[
                    ("Source", src.into()),
                    ("Dims", dims),
                    ("Size", text::bytes(e.bytes)),
                    ("Copied", format!("{age} · {}", time::clock(e.at))),
                ]));
            }
            ClipKind::Color(r, g, b) => {
                let sw = color_swatch(r, g, b, PREVIEW_IMG_W, 130, 10.0);
                self.root.append(&sw);
                let (h, s, l) = clip::rgb_to_hsl(r, g, b);
                let hex = format!("#{r:02x}{g:02x}{b:02x}");
                let t = label(&hex, &["ptitle"]);
                t.set_xalign(0.0);
                self.root.append(&t);
                self.root.append(&meta_grid(&[
                    ("RGB", format!("{r}, {g}, {b}")),
                    ("HSL", format!("{h}, {s}%, {l}%")),
                    (
                        "Source",
                        if e.from.is_empty() {
                            "unknown".into()
                        } else {
                            e.from.clone()
                        },
                    ),
                    ("Copied", format!("{age} · {}", time::clock(e.at))),
                ]));
                let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
                spacer.set_vexpand(true);
                self.root.append(&spacer);
            }
            ClipKind::Secret => {
                let well = gtk::Box::new(gtk::Orientation::Vertical, 10);
                well.add_css_class("pwell");
                well.add_css_class("caution-border");
                well.set_vexpand(true);
                let mins = e
                    .expires
                    .map(|ex| ((ex - now) / 60.0).ceil().max(1.0) as i64)
                    .unwrap_or(0);
                let warn = label(&format!("Auto-forgets in {mins} min"), &["pk", "caution"]);
                well.append(&warn);

                let revealed = self.revealed_hash.borrow().as_deref() == Some(e.hash.as_str());
                let body = if revealed {
                    truncate_display(raw_text.as_deref().unwrap_or(&e.preview))
                } else {
                    "••••••••••••••••••••••••••••••••".into()
                };
                let body_lbl = label(&body, &["ptext"]);
                body_lbl.set_wrap(true);
                body_lbl.set_wrap_mode(pango::WrapMode::Char);
                body_lbl.set_selectable(revealed);
                well.append(&body_lbl);

                let btn = gtk::Button::with_label(if revealed {
                    "Hide value"
                } else {
                    "Reveal value"
                });
                btn.set_focusable(false);
                btn.set_focus_on_click(false);
                btn.set_halign(gtk::Align::Start);
                btn.add_css_class("pbtn");
                let rev = self.revealed_hash.clone();
                let hash = e.hash.clone();
                btn.connect_clicked(move |_| {
                    {
                        let mut slot = rev.borrow_mut();
                        if slot.as_deref() == Some(hash.as_str()) {
                            *slot = None;
                        } else {
                            *slot = Some(hash.clone());
                        }
                    }
                    on_redraw();
                });
                well.append(&btn);
                self.root.append(&well);
                self.root.append(&meta_grid(&[
                    (
                        "Source",
                        if e.from.is_empty() {
                            "unknown".into()
                        } else {
                            e.from.clone()
                        },
                    ),
                    ("Size", text::bytes(e.bytes)),
                    ("Copied", format!("{age} · {}", time::clock(e.at))),
                ]));
            }
            ClipKind::Url | ClipKind::Code | ClipKind::Text => {
                let full = raw_text.as_deref().unwrap_or(&e.preview);
                let display = truncate_display(full);
                self.root.append(&text_well(&display));
                let lines = full.lines().count().max(1);
                let mut rows_meta: Vec<(&str, String)> = Vec::new();
                if kind == ClipKind::Url
                    && let Some(host) = full.trim().split('/').nth(2)
                {
                    rows_meta.push(("Host", host.to_string()));
                }
                rows_meta.push((
                    "Source",
                    if e.from.is_empty() {
                        "unknown".into()
                    } else {
                        e.from.clone()
                    },
                ));
                rows_meta.push((
                    "Length",
                    format!(
                        "{} · {} line{}",
                        text::bytes(e.bytes),
                        lines,
                        if lines == 1 { "" } else { "s" }
                    ),
                ));
                rows_meta.push(("Copied", format!("{age} · {}", time::clock(e.at))));
                self.root.append(&meta_grid(&rows_meta));
            }
        }
    }

    fn render_file(&self, path: &Path, it: &Item) {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_lowercase)
            .unwrap_or_default();
        let meta = std::fs::metadata(path).ok();
        let size = meta
            .as_ref()
            .filter(|m| m.is_file())
            .map(|m| text::bytes(m.len()))
            .unwrap_or_else(|| "folder".into());

        let is_img = matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg"
        );
        let badge = if path.is_dir() {
            "FOLDER".into()
        } else if !ext.is_empty() {
            format!("{} · {size}", ext.to_uppercase())
        } else {
            size.clone()
        };
        self.root.append(&head_row(&badge, None, &it.meta));

        let name = label(&it.title, &["ptitle"]);
        name.set_ellipsize(pango::EllipsizeMode::End);
        self.root.append(&name);

        if path.is_dir() {
            let mut entries = vec![];
            if let Ok(rd) = std::fs::read_dir(path) {
                for ent in rd.flatten() {
                    let n = ent.file_name().to_string_lossy().into_owned();
                    if n == ".git" {
                        continue;
                    }
                    let is_dir = ent.file_type().is_ok_and(|t| t.is_dir());
                    entries.push((!is_dir, n));
                }
            }
            entries.sort();
            let list_text = if entries.is_empty() {
                "(empty folder)".to_string()
            } else {
                entries
                    .iter()
                    .take(16)
                    .map(
                        |(is_file, n)| {
                            if *is_file { n.clone() } else { format!("{n}/") }
                        },
                    )
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            self.root.append(&text_well(&list_text));
        } else if is_img {
            let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
            frame.add_css_class("preview-canvas");
            frame.set_vexpand(true);
            if let Some(tex) = self.load_image(path, PREVIEW_IMG_W, PREVIEW_IMG_H) {
                let pic = gtk::Picture::for_paintable(&tex);
                pic.set_content_fit(gtk::ContentFit::Contain);
                pic.set_can_shrink(true);
                pic.set_hexpand(true);
                pic.set_vexpand(true);
                frame.append(&pic);
            } else {
                frame.append(&label("Cannot preview image", &["pk"]));
            }
            self.root.append(&frame);
        } else {
            let snippet = read_file_snippet(path);
            self.root.append(&text_well(&snippet));
        }

        let folder = path.parent().map(paths::tilde).unwrap_or_default();
        self.root.append(&meta_grid(&[
            ("Folder", folder),
            ("Size", size),
            (
                "Edited",
                if it.meta.is_empty() {
                    "unknown".into()
                } else {
                    format!("{} ago", it.meta)
                },
            ),
        ]));
    }

    fn render_repo(&self, it: &Item, ctx: &PreviewCtx<'_>) {
        self.root.append(&head_row("REPO", Some(Tone::Go), ""));
        let name = label(&it.title, &["ptitle"]);
        name.set_wrap(true);
        self.root.append(&name);
        if let Some(r) = ctx.repo {
            let branch = r.branch.clone().unwrap_or_else(|| "detached".into());
            let yard = if ctx.repo_failed {
                format!("{} task(s) · FAILED", ctx.repo_tasks)
            } else if ctx.repo_tasks > 0 {
                format!("{} task(s) healthy", ctx.repo_tasks)
            } else {
                "none".into()
            };
            self.root.append(&meta_grid(&[
                ("Path", paths::tilde(&r.path)),
                ("Branch", branch),
                ("Yard", yard),
                ("Waybill", format!("{} open card(s)", ctx.repo_cards)),
            ]));
        } else {
            self.root.append(&label(&it.sub, &["pk"]));
        }
        let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        spacer.set_vexpand(true);
        self.root.append(&spacer);
    }

    fn render_yard(&self, it: &Item, ctx: &PreviewCtx<'_>) {
        let tone = it.lamp.unwrap_or(Tone::Caution);
        self.root.append(&head_row("SWITCHYARD", Some(tone), ""));
        let name = label(&it.title, &["ptitle"]);
        name.set_wrap(true);
        self.root.append(&name);

        if let Some(t) = ctx.yard_task {
            let detail = t
                .error
                .as_deref()
                .or(t.last.as_ref().and_then(|l| l.message.as_deref()))
                .or(t.message.as_deref())
                .unwrap_or("");
            if !detail.is_empty() {
                self.root.append(&text_well(&truncate_display(detail)));
            } else if !t.description.is_empty() {
                self.root
                    .append(&text_well(&truncate_display(&t.description)));
            } else {
                let sp = gtk::Box::new(gtk::Orientation::Vertical, 0);
                sp.set_vexpand(true);
                self.root.append(&sp);
            }

            if let Some(bars) = yard_sparkline(&t.id, ctx.yard_summary) {
                self.root.append(&bars);
            }
            let mut m = vec![("ID", t.id.clone())];
            if let Some(n) = t.next_label.as_deref().filter(|s| !s.is_empty()) {
                m.push(("Next", n.into()));
            }
            if let Some(g) = &t.git
                && !g.branch.is_empty()
            {
                m.push(("Branch", g.branch.clone()));
            }
            if let Some(d) = t.dir.as_deref() {
                m.push(("Dir", paths::tilde(Path::new(d))));
            }
            self.root.append(&meta_grid(&m));
        } else {
            let sp = gtk::Box::new(gtk::Orientation::Vertical, 0);
            sp.set_vexpand(true);
            self.root.append(&sp);
            self.root.append(&label(&it.sub, &["pk"]));
        }
    }

    fn render_bind(&self, it: &Item) {
        self.root.append(&head_row("BIND", Some(Tone::Frost), ""));
        let name = label(&it.title, &["ptitle"]);
        name.set_wrap(true);
        self.root.append(&name);

        let well = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        well.add_css_class("pwell");
        well.set_halign(gtk::Align::Fill);
        well.set_valign(gtk::Align::Center);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.set_halign(gtk::Align::Center);
        row.set_hexpand(true);
        row.set_margin_top(24);
        row.set_margin_bottom(24);
        for (i, k) in it.keys.iter().enumerate() {
            if i > 0 {
                row.append(&label("+", &["pk"]));
            }
            row.append(&label(k, &["big-key"]));
        }
        well.append(&row);
        self.root.append(&well);

        let sp = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sp.set_vexpand(true);
        self.root.append(&sp);
        if !it.sub.is_empty() {
            let sub = label(&it.sub, &["pk"]);
            sub.set_wrap(true);
            self.root.append(&sub);
        }
    }

    fn render_card(&self, it: &Item, card: Option<&Card>) {
        self.root
            .append(&head_row("WAYBILL", Some(Tone::Caution), ""));
        let name = label(&it.title, &["ptitle"]);
        name.set_wrap(true);
        self.root.append(&name);
        if let Some(c) = card {
            let mut m = vec![("Lane", c.lane.clone()), ("ID", c.short().into())];
            if let Some(p) = &c.project {
                m.push(("Project", p.clone()));
            }
            if let Some(p) = &c.priority {
                m.push(("Priority", p.clone()));
            }
            if !c.tags.is_empty() {
                m.push(("Tags", c.tags.join(", ")));
            }
            self.root.append(&meta_grid(&m));
        } else {
            self.root.append(&label(&it.sub, &["pk"]));
        }
        let sp = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sp.set_vexpand(true);
        self.root.append(&sp);
    }

    fn render_calc(&self, it: &Item) {
        self.root.append(&head_row("CALC", Some(Tone::Go), ""));
        let well = gtk::Box::new(gtk::Orientation::Vertical, 8);
        well.add_css_class("pwell");
        well.set_vexpand(true);
        let inner = gtk::Box::new(gtk::Orientation::Vertical, 8);
        inner.set_valign(gtk::Align::Center);
        inner.set_vexpand(true);
        let res = label(&it.title, &["pcalc"]);
        res.set_wrap(true);
        res.set_xalign(0.5);
        inner.append(&res);
        let expr = label(&it.sub, &["pk"]);
        expr.set_xalign(0.5);
        inner.append(&expr);
        well.append(&inner);
        self.root.append(&well);
    }

    fn render_window(&self, it: &Item, current_ws: i64) {
        let tone = it.meta_tone.unwrap_or(Tone::Frost);
        self.root.append(&head_row("WINDOW", Some(tone), &it.meta));
        let name = label(&it.title, &["ptitle"]);
        name.set_wrap(true);
        name.set_wrap_mode(pango::WrapMode::WordChar);
        self.root.append(&name);
        self.root.append(&meta_grid(&[
            ("Class", it.sub.clone()),
            (
                "Workspace",
                if it.meta == "HERE" {
                    format!("{current_ws} (current)")
                } else {
                    it.meta.clone()
                },
            ),
            ("Privacy", "Blurred during screen share".into()),
        ]));
        let sp = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sp.set_vexpand(true);
        self.root.append(&sp);
    }

    fn render_note(&self, it: &Item, note: Option<&Note>, now: f64) {
        self.root
            .append(&head_row("TELEGRAPH", Some(Tone::Frost), ""));
        if let Some(n) = note {
            let full = if n.body.is_empty() {
                n.summary.clone()
            } else if n.summary.is_empty() {
                n.body.clone()
            } else {
                format!("{}\n\n{}", n.summary, n.body)
            };
            self.root.append(&text_well(&truncate_display(&full)));
            self.root.append(&meta_grid(&[
                ("App", n.app.clone()),
                ("When", time::ago(n.at / 1000.0, now)),
                ("State", n.state.clone()),
            ]));
        } else {
            self.render_fallback(it);
        }
    }

    fn render_fallback(&self, it: &Item) {
        let tag = it.source.tag().to_uppercase();
        self.root
            .append(&head_row(&tag, Some(it.source.pill_tone()), ""));
        let name = label(&it.title, &["ptitle"]);
        name.set_wrap(true);
        self.root.append(&name);
        if !it.sub.is_empty() {
            let sub = label(&it.sub, &["pk"]);
            sub.set_wrap(true);
            sub.set_wrap_mode(pango::WrapMode::WordChar);
            self.root.append(&sub);
        }
        let sp = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sp.set_vexpand(true);
        self.root.append(&sp);
    }

    fn load_image(&self, path: &Path, w: i32, h: i32) -> Option<gdk::Texture> {
        let key = path.to_path_buf();
        if let Some(cached) = self.thumbs.borrow().get(&key) {
            return cached.clone();
        }
        #[allow(deprecated)]
        let tex = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(path, w, h, true)
            .ok()
            .map(|p| gdk::Texture::for_pixbuf(&p));
        self.thumbs.borrow_mut().insert(key, tex.clone());
        tex
    }
}

fn head_row(badge_text: &str, tone: Option<Tone>, aside: &str) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let badge = label(badge_text, &["pbadge"]);
    if let Some(t) = tone {
        badge.add_css_class(t.class());
    }
    row.append(&badge);
    if !aside.is_empty() {
        let a = label(aside, &["pk"]);
        a.set_hexpand(true);
        a.set_halign(gtk::Align::End);
        row.append(&a);
    }
    row
}

fn text_well(content: &str) -> gtk::ScrolledWindow {
    let sw = gtk::ScrolledWindow::new();
    sw.set_hscrollbar_policy(gtk::PolicyType::Never);
    sw.set_vexpand(true);
    sw.add_css_class("pwell");
    let l = label(content, &["ptext"]);
    l.set_wrap(true);
    l.set_wrap_mode(pango::WrapMode::WordChar);
    l.set_selectable(true);
    l.set_yalign(0.0);
    sw.set_child(Some(&l));
    sw
}

fn meta_grid(pairs: &[(&str, String)]) -> gtk::Grid {
    let g = gtk::Grid::new();
    g.set_column_spacing(12);
    g.set_row_spacing(4);
    for (r, (k, v)) in pairs.iter().enumerate() {
        let kl = label(k, &["pk"]);
        let vl = label(v, &["pv"]);
        vl.set_hexpand(true);
        vl.set_ellipsize(pango::EllipsizeMode::Middle);
        g.attach(&kl, 0, r as i32, 1, 1);
        g.attach(&vl, 1, r as i32, 1, 1);
    }
    g
}

fn action_buttons(item: &Item, on_act: impl Fn(Key) + Clone + 'static) -> gtk::Grid {
    let g = gtk::Grid::new();
    g.set_column_homogeneous(true);
    g.set_column_spacing(7);
    g.set_row_spacing(7);
    let shown: Vec<_> = item.acts.iter().take(4).collect();
    let total = shown.len();
    for (i, act) in shown.into_iter().enumerate() {
        let b = gtk::Button::new();
        b.set_focusable(false);
        b.set_focus_on_click(false);
        b.add_css_class("pbtn");
        let lower = act.label.to_lowercase();
        if i == 0 {
            b.add_css_class("primary");
        } else if lower.contains("forget") || lower.contains("close") {
            b.add_css_class("danger");
        }
        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        inner.set_halign(gtk::Align::Center);
        let lbl = label(&rows::capitalize(&act.label), &["pbtn-label"]);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        inner.append(&lbl);
        inner.append(&label(&act.key.label(), &["kcap"]));
        b.set_child(Some(&inner));
        let k = act.key;
        let on_act = on_act.clone();
        b.connect_clicked(move |_| on_act(k));
        let col = (i % 2) as i32;
        let row = (i / 2) as i32;
        let span = if total == 3 && i == 2 { 2 } else { 1 };
        g.attach(&b, col, row, span, 1);
    }
    g
}

fn quick_prefixes(on_mode: impl Fn(Mode) + Clone + 'static) -> gtk::Box {
    let wrap = gtk::Box::new(gtk::Orientation::Vertical, 6);
    wrap.append(&label("QUICK PREFIXES", &["section"]));
    let g = gtk::Grid::new();
    g.set_column_homogeneous(true);
    g.set_column_spacing(6);
    g.set_row_spacing(6);
    const ITEMS: [(&str, &str, Mode); 8] = [
        (":", "Clipboard", Mode::Clip),
        ("/", "Files", Mode::Files),
        ("$", "Windows", Mode::Windows),
        (".", "Symbols", Mode::Symbols),
        ("#", "Yard", Mode::Yard),
        ("+", "New task", Mode::Add),
        ("=", "Math", Mode::Calc),
        (">", "Shell", Mode::Run),
    ];
    for (i, (pfx, name, mode)) in ITEMS.iter().enumerate() {
        let b = gtk::Button::new();
        b.set_focusable(false);
        b.set_focus_on_click(false);
        b.add_css_class("pfx-btn");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        row.append(&label(pfx, &["rpfx"]));
        row.append(&label(name, &["pfxlbl"]));
        b.set_child(Some(&row));
        let on_mode = on_mode.clone();
        let m = *mode;
        b.connect_clicked(move |_| on_mode(m));
        g.attach(&b, (i % 2) as i32, (i / 2) as i32, 1, 1);
    }
    wrap.append(&g);
    wrap
}

fn yard_sparkline(id: &str, summary: Option<&YardSummary>) -> Option<gtk::Box> {
    let job = summary
        .and_then(|s| s.machines.first())
        .and_then(|m| m.jobs.iter().find(|j| j.id == id))?;
    if job.runs.is_empty() {
        return None;
    }
    let last = &job.runs[job.runs.len().saturating_sub(8)..];
    let longest = last.iter().map(|r| r.duration_s).fold(0.0, f64::max);
    let box_ = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    box_.add_css_class("pspark");
    box_.set_size_request(-1, 34);
    for r in last {
        let h = if longest > 0.0 {
            (r.duration_s.max(0.0) / longest).sqrt()
        } else {
            1.0
        };
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bar.set_hexpand(true);
        bar.set_valign(gtk::Align::End);
        bar.set_size_request(8, (6.0 + 24.0 * h).round() as i32);
        bar.add_css_class("bar");
        bar.add_css_class(if r.ok { "go" } else { "stop" });
        box_.append(&bar);
    }
    Some(box_)
}

fn truncate_display(s: &str) -> String {
    let lines: Vec<&str> = s.lines().take(MAX_TEXT_LINES).collect();
    let more_lines = s.lines().count() > MAX_TEXT_LINES;
    let mut out = lines.join("\n");
    if out.chars().count() > MAX_TEXT_CHARS {
        out = out.chars().take(MAX_TEXT_CHARS).collect();
        out.push_str("\n...");
    } else if more_lines {
        out.push_str("\n...");
    }
    out
}

fn read_file_snippet(path: &Path) -> String {
    let Ok(f) = std::fs::File::open(path) else {
        return "(cannot read file)".into();
    };
    let mut buf = Vec::new();
    if f.take(MAX_FILE_BYTES).read_to_end(&mut buf).is_err() {
        return "(cannot read file)".into();
    }
    if buf.contains(&0) {
        return "Binary file".into();
    }
    let s = String::from_utf8_lossy(&buf);
    let mut out: Vec<&str> = s.lines().take(MAX_FILE_LINES).collect();
    if s.lines().count() > MAX_FILE_LINES {
        out.push("...");
    }
    if out.is_empty() {
        "(empty file)".into()
    } else {
        out.join("\n")
    }
}
