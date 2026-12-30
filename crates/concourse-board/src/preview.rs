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
use concourse_core::memory::{self, ContextMessage, MemoryHit};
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
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

const MAX_TEXT_CHARS: usize = 4000;
const MAX_TEXT_LINES: usize = 80;
const MAX_FILE_BYTES: u64 = 4096;
const MAX_FILE_LINES: usize = 26;
const MAX_DIR_ENTRIES: usize = 512;
const MAX_TRANSCRIPT_BYTES: u64 = 256 * 1024;
const PREVIEW_IMG_W: i32 = 408;
const PREVIEW_IMG_H: i32 = 260;
const PREVIEW_THUMB_CAP: usize = 16;
const ROW_THUMB_QUEUE_CAP: usize = 64;
const PREVIEW_IO_CACHE_CAP: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogbookTab {
    #[default]
    Brief,
    Marks,
    Transcript,
}

pub struct OpenWithPreview<'a> {
    pub path: &'a Path,
    pub mime: &'a str,
    pub current_default: Option<&'a str>,
    pub private: bool,
}

pub struct PreviewCtx<'a> {
    pub item: Option<&'a Item>,
    pub hidden: bool,
    pub empty_home: bool,
    pub now: f64,
    pub query: &'a str,
    pub clip_entry: Option<&'a Entry>,
    pub clip_excerpt: Option<&'a str>,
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
    pub memory_hit: Option<&'a MemoryHit>,
    pub capture_plan: Option<&'a CapturePlan>,
    pub logbook_status: Option<&'a LogbookStatus>,
    pub recording: Option<&'a Recording>,
    pub recording_title: Option<&'a str>,
    pub is_live_recording: bool,
    pub workspace: i64,
    pub open_with: Option<OpenWithPreview<'a>>,
}

/// Bounded LRU cache for decoded GTK textures.
pub struct ThumbCache {
    cap: usize,
    map: HashMap<PathBuf, Option<gdk::Texture>>,
    order: VecDeque<PathBuf>,
}

impl ThumbCache {
    pub fn new(cap: usize) -> ThumbCache {
        ThumbCache {
            cap: cap.max(1),
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn get(&mut self, path: &Path) -> Option<Option<gdk::Texture>> {
        let val = self.map.get(path)?.clone();
        if let Some(pos) = self.order.iter().position(|p| p == path) {
            self.order.remove(pos);
            self.order.push_back(path.to_path_buf());
        }
        Some(val)
    }

    pub fn insert(&mut self, path: PathBuf, tex: Option<gdk::Texture>) {
        if let Some(pos) = self.order.iter().position(|p| p == &path) {
            self.order.remove(pos);
        } else if self.order.len() >= self.cap
            && let Some(old) = self.order.pop_front()
        {
            self.map.remove(&old);
        }
        self.order.push_back(path.clone());
        self.map.insert(path, tex);
    }

    pub fn remove(&mut self, path: &Path) {
        self.map.remove(path);
        if let Some(pos) = self.order.iter().position(|p| p == path) {
            self.order.remove(pos);
        }
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

pub struct DecodedThumb {
    pub width: i32,
    pub height: i32,
    pub rowstride: usize,
    pub has_alpha: bool,
    pub data: glib::Bytes,
}

pub fn to_texture(img: DecodedThumb) -> gdk::Texture {
    let fmt = if img.has_alpha {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    gdk::MemoryTexture::new(img.width, img.height, fmt, &img.data, img.rowstride).upcast()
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
        data: p.read_pixel_bytes(),
    })
}

struct ThumbReq {
    path: PathBuf,
    w: i32,
    h: i32,
    epoch: u64,
    preview: bool,
}

#[derive(Default)]
struct ThumbQueue {
    latest_preview: Option<ThumbReq>,
    row_queue: VecDeque<ThumbReq>,
    closed: bool,
}

/// Shared single-thread thumbnail decoder with preview priority and epoch
/// cancellation so rapid scrolling never delays the active preview image.
pub struct ThumbLoader {
    tx_msg: async_channel::Sender<crate::board::Msg>,
    queue: Arc<(Mutex<ThumbQueue>, Condvar)>,
    latest_row_epoch: Arc<AtomicU64>,
    latest_preview_epoch: Arc<AtomicU64>,
    started: Cell<bool>,
}

impl ThumbLoader {
    pub fn new(tx_msg: async_channel::Sender<crate::board::Msg>) -> ThumbLoader {
        ThumbLoader {
            tx_msg,
            queue: Arc::new((Mutex::new(ThumbQueue::default()), Condvar::new())),
            latest_row_epoch: Arc::new(AtomicU64::new(0)),
            latest_preview_epoch: Arc::new(AtomicU64::new(0)),
            started: Cell::new(false),
        }
    }

    pub fn set_row_epoch(&self, epoch: u64) {
        self.latest_row_epoch.store(epoch, Ordering::Release);
        let (lock, _) = &*self.queue;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        g.row_queue.retain(|r| r.epoch == epoch);
    }

    pub fn set_preview_epoch(&self, epoch: u64) {
        self.latest_preview_epoch.store(epoch, Ordering::Release);
        let (lock, _) = &*self.queue;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        if g.latest_preview.as_ref().is_some_and(|r| r.epoch != epoch) {
            g.latest_preview = None;
        }
    }

    fn ensure_started(&self) {
        if self.started.replace(true) {
            return;
        }
        let queue = self.queue.clone();
        let tx_msg = self.tx_msg.clone();
        let row_epoch = self.latest_row_epoch.clone();
        let prev_epoch = self.latest_preview_epoch.clone();
        std::thread::spawn(move || {
            loop {
                let req = {
                    let (lock, cv) = &*queue;
                    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if let Some(r) = g.latest_preview.take() {
                            if r.epoch == prev_epoch.load(Ordering::Acquire) {
                                break r;
                            }
                            continue;
                        }
                        if let Some(r) = g.row_queue.pop_front() {
                            if r.epoch == row_epoch.load(Ordering::Acquire) {
                                break r;
                            }
                            continue;
                        }
                        if g.closed {
                            return;
                        }
                        g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
                    }
                };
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
    }

    pub fn request(
        &self,
        path: PathBuf,
        w: i32,
        h: i32,
        epoch: u64,
        preview: bool,
    ) -> Option<PathBuf> {
        self.ensure_started();
        let (lock, cv) = &*self.queue;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let req = ThumbReq {
            path,
            w,
            h,
            epoch,
            preview,
        };
        let evicted = if preview {
            self.latest_preview_epoch.store(epoch, Ordering::Release);
            let req_path = req.path.clone();
            g.latest_preview
                .replace(req)
                .filter(|old| old.epoch == epoch && old.path != req_path)
                .map(|old| old.path)
        } else {
            self.latest_row_epoch.store(epoch, Ordering::Release);
            g.row_queue.retain(|r| r.epoch == epoch);
            if let Some(existing) = g.row_queue.iter_mut().find(|r| r.path == req.path) {
                existing.w = req.w;
                existing.h = req.h;
                cv.notify_one();
                return None;
            }
            let req_path = req.path.clone();
            let dropped = if g.row_queue.len() >= ROW_THUMB_QUEUE_CAP {
                g.row_queue
                    .pop_front()
                    .filter(|old| old.epoch == epoch && old.path != req_path)
                    .map(|old| old.path)
            } else {
                None
            };
            g.row_queue.push_back(req);
            dropped
        };
        cv.notify_one();
        evicted
    }
}

impl Drop for ThumbLoader {
    fn drop(&mut self) {
        let (lock, cv) = &*self.queue;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        g.closed = true;
        cv.notify_all();
    }
}

#[derive(Clone)]
pub struct FileIoData {
    pub is_dir: bool,
    pub size_bytes: Option<u64>,
    pub content: String,
}

#[derive(Clone)]
pub struct LogbookIoData {
    pub rec_path: String,
    pub brief_path: Option<String>,
    pub transcript_path: Option<String>,
    pub expected_marks: u32,
    pub transcript_state: String,
    pub marks: Vec<MeetingMark>,
    pub brief: Option<String>,
    pub transcript: Option<String>,
    pub transcript_loaded: bool,
}

pub enum PreviewIoData {
    File {
        path: PathBuf,
        data: FileIoData,
    },
    Logbook(LogbookIoData),
    Memory {
        session_id: String,
        focus_seq: i64,
        turns: Vec<ContextMessage>,
    },
}

enum PreviewIoReq {
    File {
        epoch: u64,
        path: PathBuf,
    },
    Memory {
        epoch: u64,
        session_id: String,
        focus_seq: i64,
    },
    Logbook {
        epoch: u64,
        rec_path: String,
        brief_path: Option<String>,
        transcript_path: Option<String>,
        expected_marks: u32,
        transcript_state: String,
        want_transcript: bool,
        existing_marks: Option<Vec<MeetingMark>>,
        existing_brief: Option<Option<String>>,
    },
}

#[derive(Default)]
struct PreviewIoQueue {
    latest: Option<PreviewIoReq>,
    closed: bool,
}

struct PreviewLoader {
    tx_msg: async_channel::Sender<crate::board::Msg>,
    queue: Arc<(Mutex<PreviewIoQueue>, Condvar)>,
    started: Cell<bool>,
}

impl PreviewLoader {
    fn new(tx_msg: async_channel::Sender<crate::board::Msg>) -> PreviewLoader {
        PreviewLoader {
            tx_msg,
            queue: Arc::new((Mutex::new(PreviewIoQueue::default()), Condvar::new())),
            started: Cell::new(false),
        }
    }

    fn ensure_started(&self) {
        if self.started.replace(true) {
            return;
        }
        let queue = self.queue.clone();
        let tx_msg = self.tx_msg.clone();
        std::thread::spawn(move || {
            loop {
                let req = {
                    let (lock, cv) = &*queue;
                    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while g.latest.is_none() && !g.closed {
                        g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
                    }
                    match g.latest.take() {
                        Some(r) => r,
                        None => return,
                    }
                };
                let (epoch, data) = match req {
                    PreviewIoReq::File { epoch, path } => {
                        let data = load_file_io(&path);
                        (epoch, PreviewIoData::File { path, data })
                    }
                    PreviewIoReq::Memory {
                        epoch,
                        session_id,
                        focus_seq,
                    } => {
                        let turns =
                            memory::session_context(&paths::memory_db(), &session_id, focus_seq, 6);
                        (
                            epoch,
                            PreviewIoData::Memory {
                                session_id,
                                focus_seq,
                                turns,
                            },
                        )
                    }
                    PreviewIoReq::Logbook {
                        epoch,
                        rec_path,
                        brief_path,
                        transcript_path,
                        expected_marks,
                        transcript_state,
                        want_transcript,
                        existing_marks,
                        existing_brief,
                    } => {
                        let marks = existing_marks
                            .unwrap_or_else(|| lamps::read_meeting_marks(Path::new(&rec_path)));
                        let brief = existing_brief.unwrap_or_else(|| {
                            brief_path
                                .as_deref()
                                .and_then(|p| std::fs::read_to_string(p).ok())
                        });
                        let need_tx = want_transcript
                            || (brief.as_deref().is_none_or(|b| b.trim().is_empty())
                                && marks.is_empty());
                        let transcript = if need_tx {
                            transcript_path.as_deref().and_then(read_transcript_capped)
                        } else {
                            None
                        };
                        (
                            epoch,
                            PreviewIoData::Logbook(LogbookIoData {
                                rec_path,
                                brief_path,
                                transcript_path,
                                expected_marks,
                                transcript_state,
                                marks,
                                brief,
                                transcript,
                                transcript_loaded: need_tx,
                            }),
                        )
                    }
                };
                if tx_msg
                    .send_blocking(crate::board::Msg::PreviewReady { epoch, data })
                    .is_err()
                {
                    break;
                }
            }
        });
    }

    fn request(&self, req: PreviewIoReq) {
        self.ensure_started();
        let (lock, cv) = &*self.queue;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        g.latest = Some(req);
        cv.notify_one();
    }
}

impl Drop for PreviewLoader {
    fn drop(&mut self) {
        let (lock, cv) = &*self.queue;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        g.closed = true;
        cv.notify_all();
    }
}

fn load_file_io(path: &Path) -> FileIoData {
    let meta = std::fs::metadata(path).ok();
    let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
    let size_bytes = meta.as_ref().filter(|m| m.is_file()).map(|m| m.len());
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();
    let is_img = matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg"
    );
    let content = if is_dir {
        let mut entries = Vec::new();
        let mut truncated = false;
        if let Ok(rd) = std::fs::read_dir(path) {
            for ent in rd.flatten() {
                let n = ent.file_name().to_string_lossy().into_owned();
                if n == ".git" {
                    continue;
                }
                if entries.len() >= MAX_DIR_ENTRIES {
                    truncated = true;
                    break;
                }
                let dir = ent.file_type().is_ok_and(|t| t.is_dir());
                entries.push((!dir, n));
            }
        }
        entries.sort();
        if entries.is_empty() {
            "(empty folder)".to_string()
        } else {
            let mut out = entries
                .iter()
                .take(16)
                .map(
                    |(is_file, n)| {
                        if *is_file { n.clone() } else { format!("{n}/") }
                    },
                )
                .collect::<Vec<_>>()
                .join("\n");
            if truncated || entries.len() > 16 {
                out.push_str("\n...");
            }
            out
        }
    } else if is_img {
        String::new()
    } else {
        read_file_snippet(path)
    };
    FileIoData {
        is_dir,
        size_bytes,
        content,
    }
}

fn read_transcript_capped(path: &str) -> Option<String> {
    let f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(MAX_TRANSCRIPT_BYTES).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PreviewKey {
    id: String,
    source: Source,
    title: String,
    sub: String,
    meta: String,
    lamp: Option<Tone>,
    hidden: bool,
    empty_home: bool,
    query: String,
    revealed: bool,
    doc_focus: Option<(String, usize)>,
    doc_line: Option<usize>,
    logbook_tab: LogbookTab,
    acts: Vec<(Key, String)>,
    io_rev: u64,
    extra: String,
}

pub struct Preview {
    root: gtk::Box,
    symbol_box: gtk::Box,
    quick: gtk::Box,
    loader: Rc<ThumbLoader>,
    io_loader: PreviewLoader,
    thumb_gen: Cell<u64>,
    thumbs: RefCell<ThumbCache>,
    pending: RefCell<HashMap<PathBuf, Vec<glib::WeakRef<gtk::Picture>>>>,
    io_epoch: Cell<u64>,
    io_rev: Cell<u64>,
    file_cache: RefCell<HashMap<PathBuf, FileIoData>>,
    logbook_cache: RefCell<HashMap<String, LogbookIoData>>,
    memory_cache: RefCell<HashMap<(String, i64), Vec<ContextMessage>>>,
    revealed_hash: Rc<RefCell<Option<String>>>,
    logbook_tab: Rc<Cell<LogbookTab>>,
    doc_focus: Rc<RefCell<Option<(String, usize)>>>,
    last_item_id: RefCell<String>,
    last_key: RefCell<Option<PreviewKey>>,
    symbol_mounted: Cell<bool>,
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
    pub fn new(
        loader: Rc<ThumbLoader>,
        tx_msg: async_channel::Sender<crate::board::Msg>,
        on_mode: impl Fn(Mode) + Clone + 'static,
    ) -> Preview {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.add_css_class("preview");
        root.set_size_request(440, -1);
        root.set_hexpand(false);
        root.set_vexpand(true);

        let symbol_box = gtk::Box::new(gtk::Orientation::Vertical, 10);
        symbol_box.set_vexpand(true);
        symbol_box.set_visible(false);
        let quick = quick_prefixes(on_mode);
        quick.set_visible(false);

        Preview {
            root,
            symbol_box,
            quick,
            loader,
            io_loader: PreviewLoader::new(tx_msg),
            thumb_gen: Cell::new(0),
            thumbs: RefCell::new(ThumbCache::new(PREVIEW_THUMB_CAP)),
            pending: RefCell::new(HashMap::new()),
            io_epoch: Cell::new(0),
            io_rev: Cell::new(0),
            file_cache: RefCell::new(HashMap::new()),
            logbook_cache: RefCell::new(HashMap::new()),
            memory_cache: RefCell::new(HashMap::new()),
            revealed_hash: Rc::new(RefCell::new(None)),
            logbook_tab: Rc::new(Cell::new(LogbookTab::Brief)),
            doc_focus: Rc::new(RefCell::new(None)),
            last_item_id: RefCell::new(String::new()),
            last_key: RefCell::new(None),
            symbol_mounted: Cell::new(false),
        }
    }

    pub fn cancel_pending_thumbs(&self) {
        let next = self.thumb_gen.get().wrapping_add(1);
        self.thumb_gen.set(next);
        self.loader.set_preview_epoch(next);
        self.pending.borrow_mut().clear();
    }

    pub fn evict_thumb(&self, path: &Path) {
        self.thumbs.borrow_mut().remove(path);
        self.pending.borrow_mut().remove(path);
    }

    /// Applies a finished preview thumbnail decode. Returns `true` when the
    /// decode failed for an active waiter so the caller can redraw fallback text.
    pub fn apply_thumb(&self, epoch: u64, path: PathBuf, img: Option<DecodedThumb>) -> bool {
        if epoch != self.thumb_gen.get() {
            return false;
        }
        let tex = img.map(to_texture);
        self.thumbs.borrow_mut().insert(path.clone(), tex.clone());
        let Some(waiters) = self.pending.borrow_mut().remove(&path) else {
            return false;
        };
        if let Some(tex) = tex {
            for w in waiters {
                if let Some(pic) = w.upgrade() {
                    pic.set_paintable(Some(&tex));
                }
            }
            return false;
        }
        let had_live = waiters.iter().any(|w| w.upgrade().is_some());
        if had_live {
            self.last_key.borrow_mut().take();
        }
        had_live
    }

    pub fn apply_io_ready(&self, epoch: u64, data: PreviewIoData) -> bool {
        if epoch != self.io_epoch.get() {
            return false;
        }
        let matches_current = {
            let id = self.last_item_id.borrow();
            match &data {
                PreviewIoData::File { path, data } => {
                    let hit = id
                        .strip_prefix("file:")
                        .is_some_and(|p| Path::new(p) == path.as_path());
                    let mut cache = self.file_cache.borrow_mut();
                    if cache.len() >= PREVIEW_IO_CACHE_CAP {
                        cache.clear();
                    }
                    cache.insert(path.clone(), data.clone());
                    hit
                }
                PreviewIoData::Memory {
                    session_id,
                    focus_seq,
                    turns,
                } => {
                    let expected = format!("mem:{session_id}:{focus_seq}");
                    let hit = *id == expected;
                    let mut cache = self.memory_cache.borrow_mut();
                    if cache.len() >= PREVIEW_IO_CACHE_CAP {
                        cache.clear();
                    }
                    cache.insert((session_id.clone(), *focus_seq), turns.clone());
                    hit
                }
                PreviewIoData::Logbook(data) => {
                    let hit = id.strip_prefix("rec:").is_some_and(|p| p == data.rec_path)
                        || id
                            .strip_prefix("transcript:")
                            .and_then(|rest| rest.rsplit_once(':').map(|(p, _)| p))
                            .is_some_and(|p| {
                                p == data.rec_path || data.transcript_path.as_deref() == Some(p)
                            });
                    let mut cache = self.logbook_cache.borrow_mut();
                    if cache.len() >= PREVIEW_IO_CACHE_CAP {
                        cache.clear();
                    }
                    cache.insert(data.rec_path.clone(), data.clone());
                    hit
                }
            }
        };
        if matches_current {
            self.io_rev.set(self.io_rev.get().wrapping_add(1));
        }
        matches_current
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn symbol_container(&self) -> &gtk::Box {
        &self.symbol_box
    }

    fn clear_dynamic(&self) {
        if self.quick.parent().is_some() {
            self.root.remove(&self.quick);
        }
        if self.symbol_box.parent().is_some() {
            self.root.remove(&self.symbol_box);
        }
        clear(&self.root);
    }

    pub fn show_symbol_inspector(&self) {
        self.revealed_hash.borrow_mut().take();
        self.doc_focus.borrow_mut().take();
        self.logbook_tab.set(LogbookTab::Brief);
        self.last_item_id.borrow_mut().clear();
        if !self.symbol_mounted.replace(true) {
            self.clear_dynamic();
            self.symbol_box.set_visible(true);
            self.root.append(&self.symbol_box);
        }
        self.last_key.borrow_mut().take();
    }

    pub fn reset(&self, clear_io_cache: bool) {
        self.revealed_hash.borrow_mut().take();
        self.doc_focus.borrow_mut().take();
        self.logbook_tab.set(LogbookTab::Brief);
        self.last_item_id.borrow_mut().clear();
        self.last_key.borrow_mut().take();
        self.symbol_mounted.set(false);
        self.clear_dynamic();
        if clear_io_cache {
            self.io_epoch.set(self.io_epoch.get().wrapping_add(1));
            self.file_cache.borrow_mut().clear();
            self.logbook_cache.borrow_mut().clear();
            self.memory_cache.borrow_mut().clear();
            self.thumbs.borrow_mut().clear();
            self.pending.borrow_mut().clear();
        }
    }

    pub fn show(
        &self,
        ctx: PreviewCtx<'_>,
        on_act: impl Fn(Key) + Clone + 'static,
        on_redraw: impl Fn() + Clone + 'static,
    ) {
        let was_symbol = self.symbol_mounted.get();
        let Some(it) = ctx.item else {
            self.revealed_hash.borrow_mut().take();
            self.doc_focus.borrow_mut().take();
            self.logbook_tab.set(LogbookTab::Brief);
            self.last_item_id.borrow_mut().clear();
            let empty_key = PreviewKey {
                id: String::new(),
                source: Source::Line,
                title: String::new(),
                sub: String::new(),
                meta: String::new(),
                lamp: None,
                hidden: ctx.hidden,
                empty_home: false,
                query: String::new(),
                revealed: false,
                doc_focus: None,
                doc_line: None,
                logbook_tab: LogbookTab::Brief,
                acts: vec![],
                io_rev: 0,
                extra: String::new(),
            };
            if !was_symbol && self.last_key.borrow().as_ref() == Some(&empty_key) {
                return;
            }
            self.symbol_mounted.set(false);
            self.clear_dynamic();
            let msg = label("Select a row to inspect", &["pk"]);
            msg.set_valign(gtk::Align::Center);
            msg.set_vexpand(true);
            msg.set_halign(gtk::Align::Center);
            self.root.append(&msg);
            *self.last_key.borrow_mut() = Some(empty_key);
            return;
        };

        // Never retain a secret reveal while sharing or after moving away.
        if ctx.hidden
            || ctx.clip_entry.map(|e| e.hash.as_str()) != self.revealed_hash.borrow().as_deref()
        {
            self.revealed_hash.borrow_mut().take();
        }

        // Clear transient per-item preview state when switching rows.
        if self.last_item_id.borrow().as_str() != it.id.as_str() {
            *self.last_item_id.borrow_mut() = it.id.clone();
            self.doc_focus.borrow_mut().take();
            let cached_lb = ctx
                .recording
                .and_then(|r| self.logbook_cache.borrow().get(&r.path).cloned());
            let default_tab = match cached_lb {
                Some(lb) if lb.brief.as_deref().is_some_and(|b| !b.trim().is_empty()) => {
                    LogbookTab::Brief
                }
                Some(lb) if !lb.marks.is_empty() => LogbookTab::Marks,
                Some(_) => LogbookTab::Transcript,
                None if ctx.recording.is_some_and(|r| r.brief_path.is_some()) => LogbookTab::Brief,
                None if ctx.recording.is_some_and(|r| r.marks > 0) => LogbookTab::Marks,
                None => LogbookTab::Transcript,
            };
            self.logbook_tab.set(default_tab);
        }

        let revealed = ctx
            .clip_entry
            .is_some_and(|e| self.revealed_hash.borrow().as_deref() == Some(e.hash.as_str()));
        let key_query = if matches!(it.source, Source::Doc | Source::Transcript | Source::Memory) {
            ctx.query.to_string()
        } else {
            String::new()
        };
        let extra = match it.source {
            Source::Clip => ctx
                .clip_entry
                .map(|e| {
                    let mins = e
                        .expires
                        .map(|ex| ((ex - ctx.now) / 60.0).ceil().max(1.0) as i64)
                        .unwrap_or(0);
                    format!("{}:{mins}", e.pinned)
                })
                .unwrap_or_default(),
            Source::Task => ctx
                .yard_task
                .map(|t| {
                    let runs = ctx
                        .yard_summary
                        .and_then(|s| {
                            s.machines
                                .iter()
                                .flat_map(|m| m.jobs.iter())
                                .find(|j| j.id == t.id)
                        })
                        .map(|j| (j.runs.len(), j.runs.last().map(|r| (r.at.to_bits(), r.ok))));
                    format!(
                        "{}:{:?}:{:?}:{:?}:{:?}:{:?}:{:?}:{:?}",
                        t.phase,
                        t.step.as_deref(),
                        t.message.as_deref(),
                        t.error.as_deref(),
                        t.last.as_ref().map(|l| (
                            l.outcome.as_str(),
                            l.at.to_bits(),
                            l.message.as_deref()
                        )),
                        t.next_label.as_deref(),
                        t.git
                            .as_ref()
                            .map(|g| (g.branch.as_str(), g.dirty, g.ahead, g.behind)),
                        runs
                    )
                })
                .unwrap_or_default(),
            Source::Repo => ctx
                .repo
                .map(|r| {
                    format!(
                        "{}:{}:{}:{:?}",
                        ctx.repo_tasks,
                        ctx.repo_failed,
                        ctx.repo_cards,
                        r.branch.as_deref()
                    )
                })
                .unwrap_or_default(),
            Source::Doc => ctx
                .doc
                .map(|d| format!("{}:{}:{}", d.mtime.to_bits(), d.bytes, d.words))
                .unwrap_or_default(),
            Source::Memory => ctx
                .memory_hit
                .map(|h| {
                    format!(
                        "{}:{}:{}:{}",
                        h.session_id,
                        h.seq,
                        h.ts.to_bits(),
                        h.msg_count
                    )
                })
                .unwrap_or_default(),
            Source::Card => ctx
                .card
                .map(|c| {
                    format!(
                        "{}:{:?}:{}:{}:{:?}",
                        c.lane,
                        c.priority.as_deref(),
                        c.blocked,
                        c.decision,
                        c.tags
                    )
                })
                .unwrap_or_default(),
            Source::Notif => ctx
                .notif
                .map(|n| {
                    format!(
                        "{}:{}:{}:{}:{}:{}",
                        n.urgency,
                        n.app,
                        n.state,
                        n.summary,
                        n.body,
                        n.at.to_bits()
                    )
                })
                .unwrap_or_default(),
            Source::Capture => ctx
                .capture_plan
                .map(|p| {
                    format!(
                        "{}:{}:{}:{:?}:{:?}:{}:{:?}:{:?}",
                        p.rel,
                        p.insert_line,
                        p.create,
                        p.heading,
                        p.adds_heading,
                        p.formatted_line,
                        p.tags,
                        p.context_before
                    )
                })
                .unwrap_or_default(),
            Source::Transcript if ctx.is_live_recording => ctx
                .logbook_status
                .and_then(|s| s.meeting.as_ref())
                .map(|live| {
                    let elapsed = (ctx.now - live.started).max(0.0) as i64;
                    let marks = live.mark_entries();
                    format!(
                        "{elapsed}:{:?}:{:?}:{}:{:?}",
                        live.title.as_deref(),
                        live.calendar_summary.as_deref(),
                        marks.len(),
                        marks.last().map(|m| (m.at.to_bits(), m.note.as_deref()))
                    )
                })
                .unwrap_or_default(),
            Source::Transcript => ctx
                .recording
                .map(|r| {
                    let job = ctx.logbook_status.and_then(|s| s.job_for(&r.path));
                    format!(
                        "{}:{}:{:?}:{:?}:{:?}",
                        r.transcript,
                        r.marks,
                        r.brief_path.as_deref(),
                        r.transcript_path.as_deref(),
                        job.map(|j| (
                            &j.state,
                            &j.kind,
                            j.done,
                            j.total,
                            j.percent(),
                            &j.behind,
                            &j.error
                        ))
                    )
                })
                .unwrap_or_default(),
            _ => String::new(),
        };
        let extra = if let Some(ow) = &ctx.open_with {
            format!(
                "{}|ow:{}:{:?}:{}",
                extra,
                ow.mime,
                ow.current_default,
                ow.path.display()
            )
        } else {
            extra
        };
        let io_rev = if matches!(
            it.source,
            Source::File | Source::Transcript | Source::Memory
        ) {
            self.io_rev.get()
        } else {
            0
        };
        let key = PreviewKey {
            id: it.id.clone(),
            source: it.source,
            title: it.title.clone(),
            sub: it.sub.clone(),
            meta: it.meta.clone(),
            lamp: it.lamp,
            hidden: ctx.hidden,
            empty_home: ctx.empty_home,
            query: key_query,
            revealed,
            doc_focus: self.doc_focus.borrow().clone(),
            doc_line: ctx.doc_line,
            logbook_tab: self.logbook_tab.get(),
            acts: it
                .acts
                .iter()
                .take(4)
                .map(|a| (a.key, a.label.as_ref().to_string()))
                .collect(),
            io_rev,
            extra,
        };
        if !was_symbol && self.last_key.borrow().as_ref() == Some(&key) {
            return;
        }
        *self.last_key.borrow_mut() = Some(key);
        self.symbol_mounted.set(false);
        self.clear_dynamic();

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
            title.set_max_width_chars(30);
            title.set_valign(gtk::Align::Center);
            well.append(&title);
            let desc = label(
                "Clipboard, window, notification, note, and transcript previews stay locked while capture is active.",
                &["pk"],
            );
            desc.set_wrap(true);
            desc.set_max_width_chars(30);
            well.append(&desc);
            self.root.append(&well);
            if !it.acts.is_empty() {
                self.root.append(&action_buttons(it, on_act));
            }
            return;
        }

        if let Some(ow) = &ctx.open_with
            && it.id.starts_with("openwith:")
        {
            self.render_open_with(it, ow, ctx.hidden);
        } else {
            match it.source {
                Source::Clip => {
                    if let Some(e) = ctx.clip_entry {
                        self.render_clip(e, ctx.clip_excerpt, it, ctx.now, on_redraw);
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
                Source::Memory => {
                    if let Some(h) = ctx.memory_hit {
                        self.render_memory(h, ctx.query, ctx.now);
                    } else {
                        self.render_fallback(it);
                    }
                }
                _ => self.render_fallback(it),
            }
        }

        if ctx.empty_home {
            self.quick.set_visible(true);
            self.root.append(&self.quick);
        }

        if !it.acts.is_empty() {
            self.root.append(&action_buttons(it, on_act));
        }
    }

    fn render_clip(
        &self,
        e: &Entry,
        clip_excerpt: Option<&str>,
        it: &Item,
        now: f64,
        on_redraw: impl Fn() + 'static,
    ) {
        let store = Store::new(paths::clip_dir());
        let revealed = self.revealed_hash.borrow().as_deref() == Some(e.hash.as_str());
        let is_secret = e.kind == clip::Kind::Text && e.is_secret();
        let owned_text = if is_secret && !revealed {
            None
        } else if e.kind == clip::Kind::Text && clip_excerpt.is_none() {
            store.text(e)
        } else {
            None
        };
        let text_ref: Option<&str> = if is_secret && !revealed {
            None
        } else if e.kind == clip::Kind::Text {
            clip_excerpt.or(owned_text.as_deref())
        } else {
            None
        };
        let kind = if is_secret {
            ClipKind::Secret
        } else {
            clip::classify(e, text_ref)
        };
        let age = time::ago(e.at, now);

        let (badge, tone) = match kind {
            ClipKind::Image => ("PNG IMAGE", None),
            ClipKind::Color(..) => (
                if e.pinned { "COLOR · PINNED" } else { "COLOR" },
                e.pinned.then_some(Tone::Caution),
            ),
            ClipKind::Url => ("URL", Some(Tone::Frost)),
            ClipKind::Secret => (
                if e.pinned {
                    "SECRET · PINNED"
                } else {
                    "SECRET · EXPIRES"
                },
                Some(Tone::Caution),
            ),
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
                let keeps = match e.expires.filter(|_| !e.pinned) {
                    Some(ex) => format!(
                        "Auto-forgets in {} min",
                        ((ex - now) / 60.0).ceil().max(1.0) as i64
                    ),
                    None => "Pinned: kept until you unpin it".into(),
                };
                let warn = label(&keeps, &["pk", "caution"]);
                well.append(&warn);

                let body = if revealed {
                    truncate_display(text_ref.unwrap_or(&e.preview))
                } else {
                    "••••••••••••••••••••••••••••••••".into()
                };
                let body_lbl = label(&body, &["ptext"]);
                body_lbl.set_wrap(true);
                body_lbl.set_max_width_chars(30);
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
                let full = text_ref.unwrap_or(&e.preview);
                let display = truncate_display(full);
                self.root.append(&text_well(&display));
                let lines = full.lines().count().max(1);
                let line_label = if e.bytes as usize > full.len() {
                    format!("{lines}+ lines")
                } else if lines == 1 {
                    "1 line".to_string()
                } else {
                    format!("{lines} lines")
                };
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
                rows_meta.push(("Length", format!("{} · {line_label}", text::bytes(e.bytes))));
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
        let is_img = matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg"
        );
        let cached = self.file_cache.borrow().get(path).cloned();
        let (is_dir, size, content) = match cached {
            Some(d) => {
                let sz = d
                    .size_bytes
                    .map(text::bytes)
                    .unwrap_or_else(|| "folder".into());
                (d.is_dir, sz, Some(d.content))
            }
            None => {
                self.io_loader.request(PreviewIoReq::File {
                    epoch: self.io_epoch.get(),
                    path: path.to_path_buf(),
                });
                (false, "...".to_string(), None)
            }
        };

        let badge = if is_dir {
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

        if is_img {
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
        } else if let Some(text) = content {
            self.root.append(&text_well(&text));
        } else {
            let well = gtk::Box::new(gtk::Orientation::Vertical, 6);
            well.add_css_class("pwell");
            well.set_vexpand(true);
            let loading = label("Loading preview…", &["pk"]);
            loading.set_halign(gtk::Align::Center);
            loading.set_valign(gtk::Align::Center);
            loading.set_vexpand(true);
            well.append(&loading);
            self.root.append(&well);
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
        name.set_max_width_chars(30);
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
        name.set_max_width_chars(30);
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
        name.set_max_width_chars(30);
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
            sub.set_max_width_chars(30);
            self.root.append(&sub);
        }
    }

    fn render_card(&self, it: &Item, card: Option<&Card>) {
        self.root
            .append(&head_row("WAYBILL", Some(Tone::Caution), ""));
        let name = label(&it.title, &["ptitle"]);
        name.set_wrap(true);
        name.set_max_width_chars(30);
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
        res.set_max_width_chars(30);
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
        name.set_max_width_chars(30);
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

    fn render_memory(&self, h: &MemoryHit, query: &str, now: f64) {
        let tone = match h.kind.as_str() {
            "claude" => Tone::Frost,
            "claude-work" => Tone::Caution,
            "antigravity" => Tone::Violet,
            "t3" => Tone::Go,
            _ => Tone::Dim,
        };
        let badge = format!(
            "{} · {}",
            memory::source_badge(&h.kind).to_uppercase(),
            if h.project.is_empty() {
                "SESSION"
            } else {
                h.project.as_str()
            }
        );
        let when_short = if h.ts > 0.0 {
            time::short_ago(h.ts, now)
        } else {
            String::new()
        };
        self.root.append(&head_row(&badge, Some(tone), &when_short));

        let title = label(&h.title, &["ptitle"]);
        title.set_wrap(true);
        title.set_max_width_chars(30);
        title.set_ellipsize(pango::EllipsizeMode::End);
        title.set_lines(2);
        self.root.append(&title);

        let cached = self
            .memory_cache
            .borrow()
            .get(&(h.session_id.clone(), h.seq))
            .cloned();
        let turns = match cached {
            Some(t) => t,
            None => {
                self.io_loader.request(PreviewIoReq::Memory {
                    epoch: self.io_epoch.get(),
                    session_id: h.session_id.clone(),
                    focus_seq: h.seq,
                });
                vec![]
            }
        };

        let sw = gtk::ScrolledWindow::new();
        sw.set_hscrollbar_policy(gtk::PolicyType::Never);
        sw.set_min_content_height(140);
        sw.set_vexpand(true);
        sw.add_css_class("pwell");
        let box_turns = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let accent = accent_hex(&self.root);
        let words = markdown::query_words(query);
        if turns.is_empty() {
            let snip = memory::strip_markers(&h.snippet);
            let l = label(
                if snip.is_empty() {
                    "Loading session context..."
                } else {
                    &snip
                },
                &["ptext"],
            );
            l.set_wrap(true);
            l.set_max_width_chars(34);
            l.set_selectable(true);
            box_turns.append(&l);
        } else {
            for t in &turns {
                let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
                card.add_css_class("mem-turn");
                if t.is_match {
                    card.add_css_class("md-hit");
                }
                let hdr = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                let role_cls = if t.role == "user" {
                    "user"
                } else {
                    "assistant"
                };
                hdr.append(&label(&t.role.to_uppercase(), &["mem-role", role_cls]));
                if t.ts > 0.0 {
                    let ts_lbl = label(
                        &format!("{} {}", time::date(t.ts), time::clock(t.ts)),
                        &["mem-ts", "num"],
                    );
                    hdr.append(&ts_lbl);
                }
                if t.line_no > 0 {
                    hdr.append(&label(&format!("L{}", t.line_no), &["mem-ts", "num"]));
                }
                card.append(&hdr);

                let text_body = match t.content.char_indices().nth(1600) {
                    Some((idx, _)) => format!("{}...", &t.content[..idx]),
                    None => t.content.clone(),
                };
                let markup = highlight_words_markup(&text_body, &words, &accent);
                let body = label("", &["ptext"]);
                body.set_markup(&markup);
                body.set_wrap(true);
                body.set_max_width_chars(34);
                body.set_wrap_mode(pango::WrapMode::WordChar);
                body.set_xalign(0.0);
                body.set_selectable(true);
                card.append(&body);
                box_turns.append(&card);
            }
        }
        sw.set_child(Some(&box_turns));
        self.root.append(&sw);

        let mut meta = vec![
            ("Source", memory::source_badge(&h.kind).to_string()),
            ("Project", h.project.clone()),
            ("Turns", h.msg_count.to_string()),
        ];
        if h.ts > 0.0 {
            meta.push((
                "Date",
                format!("{} {}", time::date(h.ts), time::clock(h.ts)),
            ));
        }
        if !h.branch.is_empty() {
            meta.push(("Branch", h.branch.clone()));
        }
        if h.kind == "t3" {
            meta.push(("Thread", h.path.clone()));
        } else {
            let p_str = paths::tilde(Path::new(&h.path));
            meta.push(("File", p_str));
        }
        if !h.cwd.is_empty() {
            meta.push(("CWD", paths::tilde(Path::new(&h.cwd))));
        }
        self.root.append(&meta_grid(&meta));
    }

    pub fn set_window_mode(&self, enabled: bool) {
        self.root.set_hexpand(false);
        if enabled {
            self.root.set_size_request(480, -1);
            self.root.add_css_class("window-preview");
        } else {
            self.root.set_size_request(420, -1);
            self.root.remove_css_class("window-preview");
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
        title.set_max_width_chars(30);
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
        let words = markdown::query_words(query);
        let sw = gtk::ScrolledWindow::new();
        sw.set_hscrollbar_policy(gtk::PolicyType::Never);
        sw.set_min_content_height(190);
        sw.set_vexpand(true);
        sw.add_css_class("pwell");
        let body_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let accent_hex = accent_hex(&self.root);
        let caution_hex = ink_hex(bar_anchor::look::Ink::of(&self.root).caution);
        if blocks.is_empty() {
            body_box.append(&label("(empty note)", &["pk"]));
        } else {
            for b in &blocks {
                body_box.append(&render_md_block(b, &words, &accent_hex, &caution_hex));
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
            desc.set_max_width_chars(30);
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
            hl.set_max_width_chars(30);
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
        add.set_max_width_chars(30);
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
            tl.set_max_width_chars(30);
            self.root.append(&tl);
            if let Some(cal) = live
                .calendar_summary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let cl = label(cal, &["pk"]);
                cl.set_wrap(true);
                cl.set_max_width_chars(30);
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
                    note.set_max_width_chars(30);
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
            hint.set_max_width_chars(30);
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
            tl.set_max_width_chars(30);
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
        tl.set_max_width_chars(30);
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
            dl.set_max_width_chars(30);
            well.append(&dl);
            self.root.append(&well);
        } else {
            let active = self.logbook_tab.get();
            let cached = self.logbook_cache.borrow().get(&r.path).cloned();
            let want_tx = active == LogbookTab::Transcript;
            match &cached {
                None => {
                    self.io_loader.request(PreviewIoReq::Logbook {
                        epoch: self.io_epoch.get(),
                        rec_path: r.path.clone(),
                        brief_path: r.brief_path.clone(),
                        transcript_path: r.transcript_path.clone(),
                        expected_marks: r.marks,
                        transcript_state: r.transcript.clone(),
                        want_transcript: want_tx,
                        existing_marks: None,
                        existing_brief: None,
                    });
                }
                Some(lb)
                    if lb.brief_path != r.brief_path
                        || lb.transcript_path != r.transcript_path
                        || lb.expected_marks != r.marks
                        || lb.transcript_state != r.transcript =>
                {
                    self.io_loader.request(PreviewIoReq::Logbook {
                        epoch: self.io_epoch.get(),
                        rec_path: r.path.clone(),
                        brief_path: r.brief_path.clone(),
                        transcript_path: r.transcript_path.clone(),
                        expected_marks: r.marks,
                        transcript_state: r.transcript.clone(),
                        want_transcript: want_tx,
                        existing_marks: None,
                        existing_brief: None,
                    });
                }
                Some(lb) if want_tx && !lb.transcript_loaded => {
                    self.io_loader.request(PreviewIoReq::Logbook {
                        epoch: self.io_epoch.get(),
                        rec_path: r.path.clone(),
                        brief_path: r.brief_path.clone(),
                        transcript_path: r.transcript_path.clone(),
                        expected_marks: r.marks,
                        transcript_state: r.transcript.clone(),
                        want_transcript: true,
                        existing_marks: Some(lb.marks.clone()),
                        existing_brief: Some(lb.brief.clone()),
                    });
                }
                Some(_) => {}
            }

            let marks_count = cached
                .as_ref()
                .map_or(r.marks as usize, |lb| lb.marks.len());
            let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            for (t, lbl) in [
                (LogbookTab::Brief, "Brief".to_string()),
                (LogbookTab::Marks, format!("Marks ({marks_count})")),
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
            match (active, cached.as_ref()) {
                (_, None) => {
                    let loading = label("Loading meeting…", &["pk"]);
                    loading.set_halign(gtk::Align::Center);
                    loading.set_valign(gtk::Align::Center);
                    loading.set_vexpand(true);
                    content.append(&loading);
                }
                (LogbookTab::Brief, Some(lb)) => {
                    if let Some(brief) = lb.brief.as_deref().filter(|b| !b.trim().is_empty()) {
                        let accent_hex = accent_hex(&self.root);
                        let words = markdown::query_words(ctx.query);
                        for b in markdown::parse(brief, ctx.query, None, 16) {
                            content.append(&render_md_block(&b, &words, &accent_hex, "#ebcb8b"));
                        }
                    } else {
                        let empty = label("No brief.md in this meeting folder yet.", &["pk"]);
                        empty.set_wrap(true);
                        empty.set_max_width_chars(30);
                        content.append(&empty);
                    }
                }
                (LogbookTab::Marks, Some(lb)) => {
                    if lb.marks.is_empty() {
                        content.append(&label("No marks dropped in this meeting.", &["pk"]));
                    } else {
                        for (i, m) in lb.marks.iter().enumerate() {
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
                            nl.set_max_width_chars(30);
                            nl.set_hexpand(true);
                            row.append(&nl);
                            content.append(&row);
                        }
                    }
                }
                (LogbookTab::Transcript, Some(lb)) => {
                    if !lb.transcript_loaded {
                        let loading = label("Loading transcript…", &["pk"]);
                        loading.set_halign(gtk::Align::Center);
                        loading.set_valign(gtk::Align::Center);
                        loading.set_vexpand(true);
                        content.append(&loading);
                    } else if let Some(tx) =
                        lb.transcript.as_deref().filter(|s| !s.trim().is_empty())
                    {
                        let shown =
                            lamps::clean_transcript_excerpt(tx, MAX_TEXT_LINES, MAX_TEXT_CHARS);
                        let l = label(&shown, &["ptext"]);
                        l.set_wrap(true);
                        l.set_max_width_chars(30);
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

    fn render_open_with(&self, it: &Item, ow: &OpenWithPreview<'_>, hidden: bool) {
        self.root
            .append(&head_row("OPEN WITH", Some(Tone::Frost), &it.meta));
        let name = label(&it.title, &["ptitle"]);
        name.set_ellipsize(pango::EllipsizeMode::End);
        self.root.append(&name);
        if !it.sub.is_empty() {
            let sub = label(&it.sub, &["pk"]);
            sub.set_wrap(true);
            sub.set_max_width_chars(30);
            sub.set_wrap_mode(pango::WrapMode::WordChar);
            self.root.append(&sub);
        }
        let veil = hidden && ow.private;
        let file_name = if veil {
            "Hidden while sharing".to_owned()
        } else {
            ow.path.file_name().map_or_else(
                || ow.path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            )
        };
        let folder = if veil {
            "Hidden while sharing".to_owned()
        } else {
            ow.path.parent().map(paths::tilde).unwrap_or_default()
        };
        let mime_text = if ow.mime.is_empty() {
            "unknown"
        } else {
            ow.mime
        };
        let def_text = ow.current_default.unwrap_or("unset");
        self.root.append(&meta_grid(&[
            ("File", file_name),
            ("Folder", folder),
            ("Type", mime_text.to_owned()),
            ("Default", def_text.to_owned()),
        ]));
        let sp = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sp.set_vexpand(true);
        self.root.append(&sp);
    }

    fn render_fallback(&self, it: &Item) {
        let tag = it.source.tag().to_uppercase();
        self.root
            .append(&head_row(&tag, Some(it.source.pill_tone()), ""));
        let name = label(&it.title, &["ptitle"]);
        name.set_wrap(true);
        name.set_max_width_chars(30);
        self.root.append(&name);
        if !it.sub.is_empty() {
            let sub = label(&it.sub, &["pk"]);
            sub.set_wrap(true);
            sub.set_max_width_chars(30);
            sub.set_wrap_mode(pango::WrapMode::WordChar);
            self.root.append(&sub);
        }
        let sp = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sp.set_vexpand(true);
        self.root.append(&sp);
    }

    fn image_widget(&self, path: &Path, w: i32, h: i32, missing_text: &str) -> gtk::Widget {
        let key = path.to_path_buf();
        match self.thumbs.borrow_mut().get(&key) {
            Some(Some(tex)) => {
                let pic = gtk::Picture::for_paintable(&tex);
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
                let entry = pending.entry(key.clone()).or_default();
                entry.retain(|w| w.upgrade().is_some());
                let first = entry.is_empty();
                entry.push(pic.downgrade());
                drop(pending);
                if first
                    && let Some(displaced) =
                        self.loader
                            .request(key.clone(), w, h, self.thumb_gen.get(), true)
                    && displaced != key
                {
                    self.pending.borrow_mut().remove(&displaced);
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
    l.set_max_width_chars(30);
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
        vl.set_max_width_chars(34);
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
    let mut out = String::with_capacity(s.len().min(MAX_TEXT_CHARS + 8));
    let mut char_count = 0usize;
    let mut truncated = false;
    for (line_count, line) in s.lines().enumerate() {
        if line_count >= MAX_TEXT_LINES {
            truncated = true;
            break;
        }
        if line_count > 0 {
            if char_count >= MAX_TEXT_CHARS {
                truncated = true;
                break;
            }
            out.push('\n');
            char_count += 1;
        }
        for ch in line.chars() {
            if char_count >= MAX_TEXT_CHARS {
                truncated = true;
                break;
            }
            out.push(ch);
            char_count += 1;
        }
        if truncated {
            break;
        }
    }
    if truncated {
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
    let mut out = String::with_capacity(s.len().min(MAX_FILE_BYTES as usize));
    let mut count = 0usize;
    let mut more = false;
    for line in s.lines() {
        if count >= MAX_FILE_LINES {
            more = true;
            break;
        }
        if count > 0 {
            out.push('\n');
        }
        out.push_str(line);
        count += 1;
    }
    if count == 0 {
        return "(empty file)".into();
    }
    if more {
        out.push_str("\n...");
    }
    out
}

pub(crate) fn accent_rgba(w: &impl IsA<gtk::Widget>) -> (f64, f64, f64) {
    #[allow(deprecated)]
    if let Some(c) = w.as_ref().style_context().lookup_color("ba_accent") {
        return (c.red() as f64, c.green() as f64, c.blue() as f64);
    }
    bar_anchor::look::Ink::of(w).accent
}

fn ink_hex(rgb: (f64, f64, f64)) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        (rgb.0 * 255.0).round() as u8,
        (rgb.1 * 255.0).round() as u8,
        (rgb.2 * 255.0).round() as u8
    )
}

fn accent_hex(w: &impl IsA<gtk::Widget>) -> String {
    ink_hex(accent_rgba(w))
}

fn highlight_words_markup(text: &str, words: &[String], accent_hex: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for sp in markdown::inline_spans_with_words(text, words) {
        match sp {
            Span::Plain(s) => out.push_str(&glib::markup_escape_text(&s)),
            Span::Bold(s) => {
                out.push_str(&format!("<b>{}</b>", glib::markup_escape_text(&s)));
            }
            Span::Code(s) => {
                out.push_str(&format!("<tt>{}</tt>", glib::markup_escape_text(&s)));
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
}

fn render_md_block(b: &Block, words: &[String], accent_hex: &str, code_hex: &str) -> gtk::Widget {
    let markup_for = |text: &str| {
        let mut out = String::new();
        for sp in markdown::inline_spans_with_words(text, words) {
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
        l.set_max_width_chars(30);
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
            l.set_max_width_chars(30);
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
