//! Right-hand live preview and inspector pane for Clipboard, Files, Search,
//! Windows, Repos, Switchyard tasks, Binds, Waybill cards, and Notifications.

use bar_anchor::widgets::{clear, label};
use concourse_core::capture::CapturePlan;
use concourse_core::clip::{self, ClipKind, Entry, Store};
use concourse_core::docs::Doc;
use concourse_core::item::{Item, Key, Source, Tone};
use concourse_core::lamps::{
    self, Card, LogbookStatus, MeetingMark, Notif, Recording, YardSummary, YardTask,
};
use concourse_core::markdown::{self, Block, Span};
use concourse_core::paths;
use concourse_core::query::Mode;
use concourse_core::repos::Repo;
use concourse_core::rows;
use concourse_core::text;
use concourse_core::time;
use gtk::glib;
use gtk::prelude::*;
use gtk::{gdk, pango};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const MAX_TEXT_CHARS: usize = 4000;
const MAX_TEXT_LINES: usize = 80;
const MAX_FILE_BYTES: u64 = 4096;
const MAX_FILE_LINES: usize = 26;
const PREVIEW_IMG_W: i32 = 408;
const PREVIEW_IMG_H: i32 = 260;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogbookTab {
    #[default]
    Brief,
    Marks,
    Transcript,
}

pub struct PreviewCtx<'a> {
    pub item: Option<&'a Item>,
    pub hidden: bool,
    pub empty_home: bool,
    pub now: f64,
    pub query: &'a str,
    pub clip_entry: Option<&'a Entry>,
    pub yard_task: Option<&'a YardTask>,
    pub yard_summary: Option<&'a YardSummary>,
    pub repo: Option<&'a Repo>,
    pub repo_tasks: usize,
    pub repo_failed: bool,
    pub repo_cards: usize,
    pub card: Option<&'a Card>,
    pub notif: Option<&'a Notif>,
    pub doc: Option<&'a Doc>,
    pub doc_line: Option<usize>,
    pub capture_plan: Option<&'a CapturePlan>,
    pub logbook_status: Option<&'a LogbookStatus>,
    pub recording: Option<&'a Recording>,
    pub recording_title: Option<&'a str>,
    pub recording_brief: Option<&'a str>,
    pub recording_marks: &'a [MeetingMark],
    pub recording_transcript: Option<&'a str>,
    pub is_live_recording: bool,
    pub workspace: i64,
}

pub struct DecodedThumb {
    pub width: i32,
    pub height: i32,
    pub rowstride: usize,
    pub has_alpha: bool,
    pub data: Vec<u8>,
}

pub fn to_texture(img: DecodedThumb) -> gdk::Texture {
    let fmt = if img.has_alpha {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    gdk::MemoryTexture::new(
        img.width,
        img.height,
        fmt,
        &glib::Bytes::from_owned(img.data),
        img.rowstride,
    )
    .upcast()
}

pub fn decode_thumb(path: &Path, w: i32, h: i32) -> Option<DecodedThumb> {
    #[allow(deprecated)]
    let p = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(path, w, h, true).ok()?;
    let has_alpha = p.has_alpha();
    let expected = if has_alpha { 4 } else { 3 };
    let width = p.width();
    let height = p.height();
    let rowstride = p.rowstride();
    let min_stride = width.checked_mul(expected)?;
    if p.bits_per_sample() != 8
        || p.n_channels() != expected
        || width <= 0
        || height <= 0
        || rowstride < min_stride
    {
        return None;
    }
    Some(DecodedThumb {
        width,
        height,
        rowstride: rowstride as usize,
        has_alpha,
        data: p.read_pixel_bytes().to_vec(),
    })
}

struct ThumbReq {
    path: PathBuf,
    w: i32,
    h: i32,
    epoch: u64,
    preview: bool,
}

/// Shared single-thread thumbnail decoder so gdk-pixbuf loaders never race
/// and PNG decoding never blocks the GTK main thread.
pub struct ThumbLoader {
    tx_msg: async_channel::Sender<crate::board::Msg>,
    worker: RefCell<Option<std::sync::mpsc::Sender<ThumbReq>>>,
}

impl ThumbLoader {
    pub fn new(tx_msg: async_channel::Sender<crate::board::Msg>) -> ThumbLoader {
        ThumbLoader {
            tx_msg,
            worker: RefCell::new(None),
        }
    }

    pub fn request(&self, path: PathBuf, w: i32, h: i32, epoch: u64, preview: bool) {
        let mut slot = self.worker.borrow_mut();
        if slot.is_none() {
            let (tx, rx) = std::sync::mpsc::channel::<ThumbReq>();
            let tx_msg = self.tx_msg.clone();
            std::thread::spawn(move || {
                while let Ok(req) = rx.recv() {
                    let img = decode_thumb(&req.path, req.w, req.h);
                    if tx_msg
                        .send_blocking(crate::board::Msg::ThumbReady {
                            epoch: req.epoch,
                            path: req.path,
                            preview: req.preview,
                            img,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
            *slot = Some(tx);
        }
        if let Some(tx) = slot.as_ref() {
            let _ = tx.send(ThumbReq {
                path,
                w,
                h,
                epoch,
                preview,
            });
        }
    }
}

pub struct Preview {
    root: gtk::Box,
    loader: Rc<ThumbLoader>,
    thumb_gen: Cell<u64>,
    thumbs: RefCell<HashMap<PathBuf, Option<gdk::Texture>>>,
    pending: RefCell<HashMap<PathBuf, Vec<glib::WeakRef<gtk::Picture>>>>,
    revealed_hash: RefCell<Option<String>>,
    logbook_tab: Cell<LogbookTab>,
    doc_focus: RefCell<Option<(String, usize)>>,
    last_item_id: RefCell<String>,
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
    pub fn new(loader: Rc<ThumbLoader>) -> Preview {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.add_css_class("preview");
        root.set_size_request(440, -1);
        root.set_hexpand(false);
        root.set_vexpand(true);
        Preview {
            root,
            loader,
            thumb_gen: Cell::new(0),
            thumbs: RefCell::new(HashMap::new()),
            pending: RefCell::new(HashMap::new()),
            revealed_hash: RefCell::new(None),
            logbook_tab: Cell::new(LogbookTab::Brief),
            doc_focus: RefCell::new(None),
            last_item_id: RefCell::new(String::new()),
        }
    }

    pub fn clear_thumbs(&self) {
        self.thumb_gen.set(self.thumb_gen.get().wrapping_add(1));
        self.thumbs.borrow_mut().clear();
        self.pending.borrow_mut().clear();
    }

    pub fn apply_thumb(&self, epoch: u64, path: PathBuf, img: Option<DecodedThumb>) {
        if epoch != self.thumb_gen.get() {
            return;
        }
        let tex = img.map(to_texture);
        self.thumbs.borrow_mut().insert(path.clone(), tex.clone());
        if let Some(waiters) = self.pending.borrow_mut().remove(&path)
            && let Some(tex) = tex
        {
            for w in waiters {
                if let Some(pic) = w.upgrade() {
                    pic.set_paintable(Some(&tex));
                }
            }
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn reset(&self) {
        self.revealed_hash.borrow_mut().take();
        self.doc_focus.borrow_mut().take();
        self.logbook_tab.set(LogbookTab::Brief);
        self.last_item_id.borrow_mut().clear();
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

        // Clear transient per-item preview state when switching rows.
        if self.last_item_id.borrow().as_str() != it.id.as_str() {
            *self.last_item_id.borrow_mut() = it.id.clone();
            self.doc_focus.borrow_mut().take();
            let default_tab = if ctx.recording_brief.is_some_and(|b| !b.trim().is_empty()) {
                LogbookTab::Brief
            } else if !ctx.recording_marks.is_empty() {
                LogbookTab::Marks
            } else {
                LogbookTab::Transcript
            };
            self.logbook_tab.set(default_tab);
        }

        // Strict privacy guard: never touch blobs or real text while shared.
        if it.private && ctx.hidden {
            let badge = if ctx.is_live_recording {
                "ON AIR · PRIVATE"
            } else {
                "PRIVATE"
            };
            let aside = if ctx.is_live_recording {
                it.meta.as_str()
            } else {
                ""
            };
            self.root
                .append(&head_row(badge, Some(Tone::Caution), aside));
            let well = gtk::Box::new(gtk::Orientation::Vertical, 8);
            well.add_css_class("pwell");
            well.add_css_class("caution-border");
            well.set_vexpand(true);
            let title = label(
                if ctx.is_live_recording {
                    "A meeting (recording)"
                } else {
                    "Hidden while the screen is shared"
                },
                &["ptitle"],
            );
            title.set_wrap(true);
            title.set_valign(gtk::Align::Center);
            well.append(&title);
            let desc = label(
                "Clipboard, window, notification, note, and transcript previews stay locked while capture is active.",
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
            Source::Doc => {
                if let Some(d) = ctx.doc {
                    self.render_doc(d, ctx.doc_line, ctx.query, ctx.now, on_redraw);
                } else {
                    self.render_fallback(it);
                }
            }
            Source::Capture => {
                self.render_capture(it, ctx.capture_plan, ctx.hidden);
            }
            Source::Repo => self.render_repo(it, &ctx),
            Source::Task => self.render_yard(it, &ctx),
            Source::Bind => self.render_bind(it),
            Source::Card => self.render_card(it, ctx.card),
            Source::Calc => self.render_calc(it),
            Source::Window => self.render_window(it, ctx.workspace),
            Source::Notif => self.render_notif(it, ctx.notif, ctx.now),
            Source::Transcript => self.render_logbook(it, &ctx, on_redraw),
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
                frame.append(&self.image_widget(
                    &blob,
                    PREVIEW_IMG_W,
                    PREVIEW_IMG_H,
                    "Image blob unavailable",
                ));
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
            frame.append(&self.image_widget(
                path,
                PREVIEW_IMG_W,
                PREVIEW_IMG_H,
                "Cannot preview image",
            ));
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

    fn render_notif(&self, it: &Item, note: Option<&Notif>, now: f64) {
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

    fn render_doc(
        &self,
        d: &Doc,
        matched_line: Option<usize>,
        query: &str,
        now: f64,
        on_redraw: impl Fn() + Clone + 'static,
    ) {
        let rel_shown = paths::tilde(&d.path);
        self.root
            .append(&head_row("NOTE · MD", Some(Tone::Frost), &rel_shown));
        let title = label(&d.title, &["ptitle"]);
        title.set_wrap(true);
        title.set_ellipsize(pango::EllipsizeMode::End);
        title.set_lines(2);
        self.root.append(&title);

        let override_line = self
            .doc_focus
            .borrow()
            .as_ref()
            .filter(|(p, _)| p == &d.rel)
            .map(|(_, l)| *l);
        let focus = override_line.or(matched_line);

        if !d.headings.is_empty() {
            let chips = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            for h in d.headings.iter().take(4) {
                let b = gtk::Button::with_label(&text::one_line(&h.text, 18));
                b.set_focusable(false);
                b.set_focus_on_click(false);
                b.add_css_class("hchip");
                if focus == Some(h.line) {
                    b.add_css_class("active");
                }
                let slot = self.doc_focus.clone();
                let rel = d.rel.clone();
                let ln = h.line;
                let cb = on_redraw.clone();
                b.connect_clicked(move |_| {
                    *slot.borrow_mut() = Some((rel.clone(), ln));
                    cb();
                });
                chips.append(&b);
            }
            self.root.append(&chips);
        }

        let blocks = markdown::parse(&d.body, query, focus, 18);
        let sw = gtk::ScrolledWindow::new();
        sw.set_hscrollbar_policy(gtk::PolicyType::Never);
        sw.set_min_content_height(190);
        sw.set_vexpand(true);
        sw.add_css_class("pwell");
        let body_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let accent_hex = accent_hex(&self.root);
        let caution_hex = "#ebcb8b";
        if blocks.is_empty() {
            body_box.append(&label("(empty note)", &["pk"]));
        } else {
            for b in &blocks {
                body_box.append(&render_md_block(b, query, &accent_hex, caution_hex));
            }
        }
        if !d.tags.is_empty() {
            let tags_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            tags_row.set_margin_top(4);
            for t in d.tags.iter().take(4) {
                tags_row.append(&label(&format!("#{t}"), &["md-tag"]));
            }
            body_box.append(&tags_row);
        }
        sw.set_child(Some(&body_box));
        self.root.append(&sw);

        let mut meta = vec![
            (
                "Length",
                format!("{} words · {}", d.words, text::bytes(d.bytes)),
            ),
            ("Edited", time::ago(d.mtime, now)),
        ];
        if let Some(ln) = focus {
            meta.insert(0, ("Matched", format!("Line {ln}")));
        }
        self.root.append(&meta_grid(&meta));
    }

    fn render_capture(&self, it: &Item, plan: Option<&CapturePlan>, hidden: bool) {
        let Some(p) = plan else {
            self.render_fallback(it);
            return;
        };
        if hidden {
            self.root.append(&head_row(
                "PRIVATE · GUARD",
                Some(Tone::Caution),
                "atomic write",
            ));
            let title = label("Ready to write 1 line", &["ptitle"]);
            self.root.append(&title);
            let well = gtk::Box::new(gtk::Orientation::Vertical, 8);
            well.add_css_class("pwell");
            well.add_css_class("caution-border");
            well.set_vexpand(true);
            let desc = label(
                "Existing target file lines stay locked while screen capture is active.",
                &["pk"],
            );
            desc.set_wrap(true);
            well.append(&desc);
            self.root.append(&well);
            self.root.append(&meta_grid(&[
                ("Write", "tmp file + atomic rename".into()),
                ("Git", "no auto-commit / no push".into()),
            ]));
            return;
        }
        let badge = if p.create {
            "CREATE · MD"
        } else {
            "APPEND · DIFF"
        };
        self.root
            .append(&head_row(badge, Some(Tone::Go), "atomic write"));
        let title_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let name = p
            .target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.rel.clone());
        let tl = label(&name, &["ptitle"]);
        tl.set_ellipsize(pango::EllipsizeMode::End);
        title_row.append(&tl);
        if let Some(h) = &p.heading {
            title_row.append(&label(&format!("## {h}"), &["sec-chip"]));
        }
        self.root.append(&title_row);

        let sw = gtk::ScrolledWindow::new();
        sw.set_hscrollbar_policy(gtk::PolicyType::Never);
        sw.set_min_content_height(170);
        sw.set_vexpand(true);
        sw.add_css_class("pwell");
        let diff_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        for (ln, line) in p.context_before.iter().rev().take(2).rev() {
            let shown = text::one_line(line, 58);
            let l = label(&format!("{ln:>3}  {shown}"), &["diff-line"]);
            l.set_ellipsize(pango::EllipsizeMode::End);
            l.set_xalign(0.0);
            diff_box.append(&l);
        }
        if let Some(h) = &p.adds_heading
            && !p.create
        {
            let hl = label(&format!("+    {h}"), &["diff-head"]);
            hl.set_wrap(true);
            hl.set_wrap_mode(pango::WrapMode::WordChar);
            hl.set_xalign(0.0);
            diff_box.append(&hl);
        }
        let shown_add = if p.create {
            p.formatted_line.trim().to_string()
        } else {
            format!("+{:<3} {}", p.insert_line, p.formatted_line)
        };
        let add = label(&shown_add, &["diff-add"]);
        add.set_wrap(true);
        add.set_wrap_mode(pango::WrapMode::WordChar);
        add.set_xalign(0.0);
        diff_box.append(&add);
        sw.set_child(Some(&diff_box));
        self.root.append(&sw);

        self.root.append(&meta_grid(&[
            ("Target", paths::tilde(&p.target)),
            (
                "Placement",
                if p.create {
                    "Refuses overwrite if exists".into()
                } else if p.adds_heading.is_some() {
                    "Creates heading at EOF".into()
                } else {
                    "End of section".into()
                },
            ),
            (
                "Tags",
                if p.tags.is_empty() {
                    "none".into()
                } else {
                    p.tags
                        .iter()
                        .map(|t| format!("#{t}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                },
            ),
            ("Git", "no auto-commit / no push".into()),
        ]));
    }

    fn render_logbook(
        &self,
        it: &Item,
        ctx: &PreviewCtx<'_>,
        on_redraw: impl Fn() + Clone + 'static,
    ) {
        if let Some(st) = ctx.logbook_status
            && ctx.is_live_recording
            && let Some(live) = &st.meeting
        {
            let elapsed = time::clock_hms((ctx.now - live.started).max(0.0));
            self.root
                .append(&head_row("ON AIR · MEETING", Some(Tone::Stop), &elapsed));
            let title_text = live
                .title
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("Live meeting");
            let tl = label(title_text, &["ptitle"]);
            tl.set_wrap(true);
            self.root.append(&tl);
            if let Some(cal) = live
                .calendar_summary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let cl = label(cal, &["pk"]);
                cl.set_wrap(true);
                self.root.append(&cl);
            }

            let well = gtk::Box::new(gtk::Orientation::Vertical, 6);
            well.add_css_class("pwell");
            well.set_vexpand(true);
            let marks = live.mark_entries();
            well.append(&label(
                &format!("LIVE MARKS & ASIDES ({})", marks.len()),
                &["pk"],
            ));
            if marks.is_empty() {
                well.append(&label("No marks dropped yet.", &["pk"]));
            } else {
                for m in &marks {
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                    row.add_css_class("mark-row");
                    row.append(&label(&time::clock_hms(m.at), &["mchip"]));
                    if let Some(k) = m
                        .kind
                        .as_deref()
                        .map(str::trim)
                        .filter(|k| !k.is_empty() && *k != "mark")
                    {
                        row.append(&label(k, &["mkind"]));
                    }
                    let note = label(m.note.as_deref().unwrap_or("(mark)"), &["pv"]);
                    note.set_wrap(true);
                    note.set_hexpand(true);
                    row.append(&note);
                    well.append(&row);
                }
            }
            let hint = label(
                "Type ?+ <aside> from Super+D to add a timestamped mark note without stopping.",
                &["pk"],
            );
            hint.set_wrap(true);
            well.append(&hint);
            self.root.append(&well);
            return;
        }

        let Some(r) = ctx.recording else {
            self.render_fallback(it);
            return;
        };
        let title_str = ctx.recording_title.unwrap_or(&it.title);
        if r.kind == "screen" {
            self.root.append(&head_row(
                "SCREEN · MP4",
                Some(Tone::Violet),
                &time::duration_short(r.length),
            ));
            let tl = label(title_str, &["ptitle"]);
            tl.set_wrap(true);
            self.root.append(&tl);
            let well = gtk::Box::new(gtk::Orientation::Vertical, 6);
            well.add_css_class("pwell");
            well.set_vexpand(true);
            let msg = label("No transcript for screen captures", &["pk"]);
            msg.set_halign(gtk::Align::Center);
            msg.set_valign(gtk::Align::Center);
            msg.set_vexpand(true);
            well.append(&msg);
            self.root.append(&well);
            self.root.append(&meta_grid(&[
                ("File", paths::tilde(Path::new(&r.path))),
                ("Size", text::bytes(r.bytes)),
            ]));
            return;
        }

        let job = ctx.logbook_status.and_then(|s| s.job_for(&r.path));
        let (badge, tone) = if let Some(j) = job {
            let is_brief = j.kind == "brief";
            if j.state == "running" {
                (
                    if is_brief { "BRIEFING" } else { "TRANSCRIBING" },
                    Tone::Caution,
                )
            } else if j.state == "queued" {
                (
                    if is_brief { "BRIEF QUEUED" } else { "QUEUED" },
                    Tone::Caution,
                )
            } else {
                (if is_brief { "BRIEF FAILED" } else { "FAILED" }, Tone::Stop)
            }
        } else if r.transcript == "ready" {
            ("MEETING · READY", Tone::Go)
        } else {
            ("MEETING", Tone::Stop)
        };
        self.root.append(&head_row(
            badge,
            Some(tone),
            &format!(
                "{} · {}",
                time::date(r.started),
                time::duration_short(r.length)
            ),
        ));
        let tl = label(title_str, &["ptitle"]);
        tl.set_wrap(true);
        tl.set_ellipsize(pango::EllipsizeMode::End);
        tl.set_lines(2);
        self.root.append(&tl);

        if let Some(j) = job {
            let well = gtk::Box::new(gtk::Orientation::Vertical, 8);
            well.add_css_class("pwell");
            well.set_vexpand(true);
            if let Some(pct) = j.percent() {
                let pb = gtk::ProgressBar::new();
                pb.set_fraction(pct as f64 / 100.0);
                well.append(&pb);
            }
            let detail = if let Some(err) = &j.error {
                err.clone()
            } else if let Some(b) = &j.behind {
                format!("Waiting behind {b}")
            } else if j.kind == "brief" {
                "Generating brief...".into()
            } else {
                format!(
                    "Transcribing {}/{}",
                    (j.done + 1).min(j.total.max(1)),
                    j.total.max(1)
                )
            };
            let dl = label(&detail, &["pk"]);
            dl.set_wrap(true);
            well.append(&dl);
            self.root.append(&well);
        } else {
            let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            let active = self.logbook_tab.get();
            for (t, lbl) in [
                (LogbookTab::Brief, "Brief".to_string()),
                (
                    LogbookTab::Marks,
                    format!("Marks ({})", ctx.recording_marks.len()),
                ),
                (LogbookTab::Transcript, "Transcript".to_string()),
            ] {
                let b = gtk::Button::with_label(&lbl);
                b.set_focusable(false);
                b.set_focus_on_click(false);
                b.add_css_class("ptab");
                if t == active {
                    b.add_css_class("active");
                }
                let tab_cell = self.logbook_tab.clone();
                let cb = on_redraw.clone();
                b.connect_clicked(move |_| {
                    tab_cell.set(t);
                    cb();
                });
                tabs.append(&b);
            }
            self.root.append(&tabs);

            let sw = gtk::ScrolledWindow::new();
            sw.set_hscrollbar_policy(gtk::PolicyType::Never);
            sw.set_min_content_height(170);
            sw.set_vexpand(true);
            sw.add_css_class("pwell");
            let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
            match active {
                LogbookTab::Brief => {
                    if let Some(brief) = ctx.recording_brief.filter(|b| !b.trim().is_empty()) {
                        let accent_hex = accent_hex(&self.root);
                        for b in markdown::parse(brief, ctx.query, None, 16) {
                            content.append(&render_md_block(&b, ctx.query, &accent_hex, "#ebcb8b"));
                        }
                    } else {
                        let empty = label("No brief.md in this meeting folder yet.", &["pk"]);
                        empty.set_wrap(true);
                        content.append(&empty);
                    }
                }
                LogbookTab::Marks => {
                    if ctx.recording_marks.is_empty() {
                        content.append(&label("No marks dropped in this meeting.", &["pk"]));
                    } else {
                        for (i, m) in ctx.recording_marks.iter().enumerate() {
                            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                            row.add_css_class("mark-row");
                            row.append(&label(&time::clock_hms(m.at), &["mchip"]));
                            if let Some(k) = m
                                .kind
                                .as_deref()
                                .map(str::trim)
                                .filter(|k| !k.is_empty() && *k != "mark")
                            {
                                row.append(&label(k, &["mkind"]));
                            }
                            let txt = m
                                .note
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .map(String::from)
                                .unwrap_or_else(|| format!("Mark {}", i + 1));
                            let nl = label(&txt, &["pv"]);
                            nl.set_wrap(true);
                            nl.set_hexpand(true);
                            row.append(&nl);
                            content.append(&row);
                        }
                    }
                }
                LogbookTab::Transcript => {
                    if let Some(tx) = ctx.recording_transcript.filter(|s| !s.trim().is_empty()) {
                        let cleaned = lamps::clean_transcript(tx);
                        let shown = truncate_display(&cleaned);
                        let l = label(&shown, &["ptext"]);
                        l.set_wrap(true);
                        l.set_wrap_mode(pango::WrapMode::WordChar);
                        l.set_selectable(true);
                        l.set_yalign(0.0);
                        content.append(&l);
                    } else {
                        content.append(&label("No transcript ready yet.", &["pk"]));
                    }
                }
            }
            sw.set_child(Some(&content));
            self.root.append(&sw);
        }

        self.root.append(&meta_grid(&[
            (
                "Audio",
                format!(
                    "{} chunk{} · {} · {} mark{}",
                    r.chunks,
                    if r.chunks == 1 { "" } else { "s" },
                    time::duration_short(r.length),
                    r.marks,
                    if r.marks == 1 { "" } else { "s" }
                ),
            ),
            ("Folder", paths::tilde(Path::new(&r.path))),
        ]));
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

    fn image_widget(&self, path: &Path, w: i32, h: i32, missing_text: &str) -> gtk::Widget {
        let key = path.to_path_buf();
        match self.thumbs.borrow().get(&key) {
            Some(Some(tex)) => {
                let pic = gtk::Picture::for_paintable(tex);
                pic.set_content_fit(gtk::ContentFit::Contain);
                pic.set_can_shrink(true);
                pic.set_hexpand(true);
                pic.set_vexpand(true);
                pic.upcast()
            }
            Some(None) => {
                let missing = label(missing_text, &["pk"]);
                missing.set_margin_top(24);
                missing.set_margin_bottom(24);
                missing.set_halign(gtk::Align::Center);
                missing.upcast()
            }
            None => {
                let pic = gtk::Picture::new();
                pic.set_content_fit(gtk::ContentFit::Contain);
                pic.set_can_shrink(true);
                pic.set_hexpand(true);
                pic.set_vexpand(true);
                let mut pending = self.pending.borrow_mut();
                let first = !pending.contains_key(&key);
                pending
                    .entry(key.clone())
                    .or_default()
                    .push(pic.downgrade());
                drop(pending);
                if first {
                    self.loader.request(key, w, h, self.thumb_gen.get(), true);
                }
                pic.upcast()
            }
        }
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
    const ITEMS: [(&str, &str, Mode); 10] = [
        (";", "Notes", Mode::Notes),
        ("++", "Capture", Mode::Capture),
        ("?", "Logbook", Mode::Transcripts),
        (":", "Clipboard", Mode::Clip),
        ("/", "Files", Mode::Files),
        ("$", "Windows", Mode::Windows),
        (".", "Symbols", Mode::Symbols),
        ("#", "Yard", Mode::Yard),
        ("+", "New task", Mode::Add),
        ("=", "Math", Mode::Calc),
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

fn accent_hex(w: &impl IsA<gtk::Widget>) -> String {
    let (ar, ag, ab) = bar_anchor::look::Ink::of(w).accent;
    format!(
        "#{:02x}{:02x}{:02x}",
        (ar * 255.0).round() as u8,
        (ag * 255.0).round() as u8,
        (ab * 255.0).round() as u8
    )
}

fn render_md_block(b: &Block, query: &str, accent_hex: &str, code_hex: &str) -> gtk::Widget {
    let markup_for = |text: &str| {
        let mut out = String::new();
        for sp in markdown::inline_spans(text, query) {
            match sp {
                Span::Plain(s) => out.push_str(&glib::markup_escape_text(&s)),
                Span::Bold(s) => {
                    out.push_str(&format!("<b>{}</b>", glib::markup_escape_text(&s)));
                }
                Span::Code(s) => {
                    out.push_str(&format!(
                        "<tt><span foreground=\"{code_hex}\">{}</span></tt>",
                        glib::markup_escape_text(&s)
                    ));
                }
                Span::Highlight(s) => {
                    out.push_str(&format!(
                        "<b><span background=\"{accent_hex}40\">{}</span></b>",
                        glib::markup_escape_text(&s)
                    ));
                }
            }
        }
        out
    };
    let make_lbl = |markup: &str, classes: &[&str]| {
        let l = label("", classes);
        l.set_markup(markup);
        l.set_wrap(true);
        l.set_wrap_mode(pango::WrapMode::WordChar);
        l.set_xalign(0.0);
        l.set_selectable(true);
        l
    };
    match b {
        Block::Heading { text, hit, .. } => {
            let l = make_lbl(&markup_for(text), &["md-h"]);
            if *hit {
                l.add_css_class("md-hit");
            }
            l.upcast()
        }
        Block::Paragraph { text, hit, .. } => {
            let l = make_lbl(&markup_for(text), &["ptext"]);
            if *hit {
                l.add_css_class("md-hit");
            }
            l.upcast()
        }
        Block::ListItem {
            marker, text, hit, ..
        } => {
            let l = make_lbl(
                &format!("{} {}", glib::markup_escape_text(marker), markup_for(text)),
                &["ptext"],
            );
            if *hit {
                l.add_css_class("md-hit");
            }
            l.upcast()
        }
        Block::Quote { text, hit, .. } => {
            let l = make_lbl(&markup_for(text), &["md-quote"]);
            if *hit {
                l.add_css_class("md-hit");
            }
            l.upcast()
        }
        Block::Code { text, hit, .. } => {
            let l = label(&truncate_display(text), &["md-code"]);
            l.set_wrap(true);
            l.set_xalign(0.0);
            if *hit {
                l.add_css_class("md-hit");
            }
            l.upcast()
        }
        Block::Table { rows, hit, .. } => {
            let g = gtk::Grid::new();
            g.set_column_spacing(10);
            g.set_row_spacing(3);
            if *hit {
                g.add_css_class("md-hit");
            }
            for (ri, r) in rows.iter().take(6).enumerate() {
                for (ci, cell) in r.iter().take(4).enumerate() {
                    let cls = if ri == 0 { &["md-h"][..] } else { &["pv"][..] };
                    let l = label(cell, cls);
                    l.set_xalign(0.0);
                    l.set_ellipsize(pango::EllipsizeMode::End);
                    g.attach(&l, ci as i32, ri as i32, 1, 1);
                }
            }
            g.upcast()
        }
    }
}
