//! The box: a query line, the rows that answer it, and a footer that says
//! what the keys do to the selected row.

use crate::act;
use crate::footer::KeyFooter;
use crate::grid::{self, AppsGrid, SymbolInspector, SymbolsGrid};
use crate::preview::{
    self, DecodedThumb, OpenWithPreview, Preview, PreviewCtx, PreviewIoData, ThumbCache,
    ThumbLoader,
};
use crate::sources::{self, ClipCache, Here, Part, SymbolBundle, WorkerPool};
use crate::tiles::{Head, Said, TileView, drawing};
use bar_anchor::BarHint;
use bar_anchor::drawer::{Close, Drawer, Options, Scrim, ToggleAction};
use bar_anchor::widgets::{Again, Notice, Tone as NoticeTone, clear, key_badge, label};
use concourse_core::capture::{self, CapturePlan};
use concourse_core::clip::{self, ClipFilter, ClipKind, Kind, Store};
use concourse_core::config::{Config, View};
use concourse_core::docs::{self, Doc, DocHit};
use concourse_core::files::FileIndex;
use concourse_core::history::History;
use concourse_core::hypr::Client;
use concourse_core::item::{Action, Icon, Item, Key, Leave, Source, Tone};
use concourse_core::lamps::{
    self, Card, Day, LogbookFilter, LogbookStatus, Notif, NotifQuery, Tablet, Tannoy, YardSummary,
    YardTask,
};
use concourse_core::memory::{self, MemoryHit, MemoryQuery, MemorySource, MemoryStats};
use concourse_core::protocol::{BoardCmd, Dmenu, Picked, Request, State};
use concourse_core::query::{self, Mode};
use concourse_core::repos::Repo;
use concourse_core::rows::{self, Ctx, Verbs};
use concourse_core::share::{CheckAction, OpenPrivacy, Verdict};
use concourse_core::symbols::{Symbol, SymbolGroup};
use concourse_core::tiles::{self, Dir};
use concourse_core::yard::{self, Place};
use concourse_core::{desktop, files, matcher, paths, power, time};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

pub enum Msg {
    /// Another app's drawer opened: close this one.
    OtherDrawerOpened,
    /// A command from `concourse`, with its connection (a dmenu answers on
    /// it).
    Cmd(BoardCmd, UnixStream),
    Part(Part),
    /// A live state update or disconnect (`None`) from the daemon subscription.
    DaemonEvent(Option<State>),
    /// A background `files::search` finished.
    FilesSearched {
        epoch: u64,
        mixed: bool,
        index_ver: u64,
        text: String,
        limit: usize,
        rows: Vec<Item>,
    },
    /// A background thumbnail decode finished.
    ThumbReady {
        epoch: u64,
        path: PathBuf,
        preview: bool,
        img: Option<DecodedThumb>,
    },
    /// A background file/directory/logbook preview read finished.
    PreviewReady {
        epoch: u64,
        data: PreviewIoData,
    },
    /// Refreshed window list after closing a window.
    WindowsRefreshed(Vec<Client>),
    /// The focused window's working directory finished loading.
    Cwd(u64, Option<PathBuf>),
    /// A `Run` row that started in this open finished.
    Ran(u64, Result<(), String>),
    /// Something would be cut off that the box had not said: the open, the
    /// press it is about, and what to ask.
    LeaveAsks(u64, String, Action),
    /// A search off the main thread finished.
    Found(u64, Found),
    /// Background MIME type and default handler lookup finished for Open with.
    OpenWithReady {
        epoch: u64,
        token: u64,
        mime: String,
        current_default: Option<String>,
    },
    /// `lamproom defaults set` finished for Open with.
    DefaultSet {
        epoch: u64,
        token: u64,
        mime: String,
        desktop_id: String,
        app_name: String,
        result: Result<(Option<String>, Option<String>), String>,
    },
    /// The screen share check after an open, tagged with `(open_epoch, check_token)`.
    ShareCheck(u64, u64, Option<State>),
    ConfigChanged,
}

/// Rows a search found, and what it searched for.
#[derive(Clone, Default)]
pub struct Found {
    key: String,
    rows: Vec<Item>,
    memory_hits: Vec<MemoryHit>,
}

/// Transcripts read lately, up to [`TRANSCRIPT_CACHE_BYTES`].
#[derive(Default)]
struct TranscriptCache {
    kept: HashMap<String, (Option<SystemTime>, Arc<str>)>,
    bytes: usize,
}

impl TranscriptCache {
    fn get(&mut self, path: &str) -> Arc<str> {
        let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
        if let Some((at, t)) = self.kept.get(path)
            && *at == mtime
        {
            return t.clone();
        }
        if let Some((_, old)) = self.kept.remove(path) {
            self.bytes -= old.len();
        }
        let t: Arc<str> = std::fs::read_to_string(path).unwrap_or_default().into();
        while self.bytes + t.len() > TRANSCRIPT_CACHE_BYTES
            && let Some(k) = self.kept.keys().next().cloned()
            && let Some((_, old)) = self.kept.remove(&k)
        {
            self.bytes -= old.len();
        }
        self.bytes += t.len();
        self.kept.insert(path.into(), (mtime, t.clone()));
        t
    }
}

struct FileJob {
    epoch: u64,
    mixed: bool,
    index: Arc<FileIndex>,
    index_ver: u64,
    text: String,
    now: f64,
    work: Vec<PathBuf>,
    limit: usize,
    cfg: Config,
    workspace: i64,
}

const APP_CSS: &str = include_str!("style.css");

/// The Switchyard screen's section asides and machines.
type YardHead = (Vec<(String, String)>, Vec<Place>);

/// The Switchyard screen's width at least, and its list's height at most:
/// four tiles a row need more room than rows do.
const YARD_WIDTH: f64 = 1180.0;
const YARD_HEIGHT: i32 = 720;
/// The list's height at most elsewhere.
const LIST_HEIGHT: i32 = 620;
/// Share of the monitor height the panel may occupy at most.
const MAX_HEIGHT_SHARE: f64 = 0.84;

/// How often an open Switchyard screen asks again.
const YARD_TICK: Duration = Duration::from_secs(2);

/// A private row's title while the screen is shared. The row draws blurred
/// decoy text in its place (see `share::decoy`).
const HIDDEN: &str = "Hidden while the screen is shared";

/// How long an open waits for the daemon to say whether the screen is
/// shared. It answers in well under a millisecond.
const SHARE_WAIT_MS: u64 = 150;

/// Rows a mixed search shows from the file index, under the rest.
const MIXED_FILES: usize = 4;
const ROW_THUMB_CAP: usize = 64;
const TRANSCRIPT_CACHE_BYTES: usize = 32 * 1024 * 1024;
/// Row widgets kept while the box is hidden.
const KEEP_SLOTS: usize = 40;
/// Lines a dmenu draws; typing narrows the rest.
const DMENU_ROWS: usize = 200;
/// A list left alone this long holds on to its selected row.
const SETTLED: Duration = Duration::from_millis(600);

const RAIL_TABS: [(Mode, &str, &str); 10] = [
    (Mode::All, "All", ""),
    (Mode::Power, "Power", ""),
    (Mode::Clip, "Clip", ":"),
    (Mode::Files, "Files", "/"),
    (Mode::Notes, "Notes", ";"),
    (Mode::Transcripts, "Logbook", "?"),
    (Mode::Memory, "Memory", "??"),
    (Mode::Windows, "Win", "$"),
    (Mode::Symbols, "Sym", "."),
    (Mode::Yard, "Yard", "#"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveView {
    Rows,
    Symbols,
    Apps,
    Tiles,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SubbarKey {
    Hidden,
    Clip(usize, usize, usize, usize),
    Symbols,
    Notes(usize, Vec<(String, usize)>),
    Logbook(Vec<usize>),
    Memory(usize, Vec<(String, usize)>),
    Apps(Vec<String>),
}

struct RowSlot {
    section_lbl: gtk::Label,
    row_box: gtk::Box,
    icon_wrap: gtk::Box,
    text_box: gtk::Box,
    title_lbl: gtk::Label,
    sub_lbl: gtk::Label,
    keys_box: gtk::Box,
    lamp_lbl: gtk::Label,
    right_lbl: gtk::Label,
    click_idx: Rc<Cell<usize>>,
    last_section: Option<Cow<'static, str>>,
    last_icon: Option<Icon>,
    last_icon_title: String,
    last_icon_pending: bool,
    last_title: String,
    last_sub: String,
    last_keys: Vec<String>,
    last_lamp: Option<Tone>,
    last_right_text: String,
    last_right_classes: &'static [&'static str],
    last_veiled: bool,
}

struct RailState {
    buttons: [gtk::Button; 10],
    yard_dot: gtk::Label,
    lb_dot: gtk::Label,
    last_active: Cell<Option<Mode>>,
    last_yard_failed: Cell<bool>,
    last_lb_live: Cell<bool>,
}

struct SubbarState {
    key: SubbarKey,
    buttons: Vec<gtk::Button>,
    active_idx: Option<usize>,
}

impl Default for SubbarState {
    fn default() -> Self {
        SubbarState {
            key: SubbarKey::Hidden,
            buttons: Vec::new(),
            active_idx: None,
        }
    }
}

#[derive(Default)]
struct Data {
    apps: Vec<Item>,
    desktop_entries: Option<Arc<Vec<desktop::Entry>>>,
    mime_db: Option<Arc<desktop::MimeDb>>,
    all_apps_rows: Vec<Item>,
    app_letters: Vec<String>,
    binds: Vec<Item>,
    yard: Vec<YardTask>,
    summary: Option<YardSummary>,
    running: Vec<String>,
    /// When Switchyard last answered, and whether its last answer never came.
    yard_heard: Option<f64>,
    yard_quiet: bool,
    preflight: Option<power::Preflight>,
    cards: Vec<Card>,
    open_cards: Vec<Card>,
    card_rows: Vec<Item>,
    repos: Vec<Repo>,
    repo_rows: Vec<Item>,
    agenda: Vec<Day>,
    tannoy: Option<Tannoy>,
    tablet: Option<Tablet>,
    /// Unset until `layover status` has answered once.
    layover: Option<power::Layover>,
    files: Option<Arc<FileIndex>>,
    /// Monotonic counter incremented each time a fresh file index arrives.
    files_ver: u64,
    /// The index's build time when it was read.
    files_built: Option<f64>,
    clip_cache: Option<Arc<ClipCache>>,
    /// Changes with `clip_cache`.
    clip_ver: u64,
    docs: Option<Arc<Vec<Doc>>>,
    doc_mixed_rows: Vec<Item>,
    doc_mixed_at: f64,
    doc_folders: Vec<(String, usize)>,
    memory_stats: Option<MemoryStats>,
    symbols: Option<SymbolBundle>,
    notifs: Option<Result<Vec<Notif>, String>>,
    notifs_since: String,
    logbook: Option<LogbookStatus>,
    /// Logbook was asked and did not answer.
    logbook_quiet: bool,
    state: Option<State>,
    /// When each source was last asked for.
    asked: HashMap<&'static str, Instant>,
}

impl Data {
    fn rebuild_repo_rows(&mut self, cfg: &Config) {
        self.repo_rows = rows::repos(&self.repos, &self.yard, &self.open_cards, cfg);
    }

    fn rebuild_doc_mixed(&mut self, cfg: &Config, now: f64) {
        if let Some(docs) = &self.docs {
            self.doc_mixed_rows = rows::doc_mixed(docs, cfg, now);
            self.doc_mixed_at = now;
        } else {
            self.doc_mixed_rows.clear();
            self.doc_mixed_at = -1.0;
        }
    }
}

#[derive(Clone)]
struct OpenWithState {
    target: Item,
    path: PathBuf,
    work_dir: Option<PathBuf>,
    private: bool,
    mime: String,
    current_default: Option<String>,
    loading: bool,
    prev_query: String,
    prev_selected: usize,
    prev_selected_id: Option<String>,
    token: u64,
}

/// One open's state, forgotten on close.
#[derive(Default)]
struct Open {
    base: Mode,
    alt_tab: bool,
    dmenu: Option<(Dmenu, UnixStream)>,
    dmenu_rows: Vec<Item>,
    /// Privacy/probe state for this open (hidden, probed).
    privacy: OpenPrivacy,
    /// The actions of this row are listed instead of the rows.
    acts_of: Option<Item>,
    /// The row it was opened from.
    acts_row: usize,
    /// Inline "Open with..." menu state for a file row.
    open_with: Option<OpenWithState>,
    busy: bool,
    /// The focused window's working directory, for a new task's project.
    cwd: Option<PathBuf>,
    /// The press [`Msg::LeaveAsks`] was about, what it asked, and what the box
    /// has said since.
    leave_asks: Option<(String, String, Vec<String>)>,
}

pub struct Board {
    app: gtk::Application,
    drawer: Rc<Drawer>,
    #[cfg(test)]
    panel: gtk::Box,
    tx: async_channel::Sender<Msg>,
    pool: WorkerPool,
    history_saver: HistorySaver,
    daemon_subscribed: Cell<bool>,
    open_epoch: Cell<u64>,
    /// Changes with every screen shown, so a slow run knows its own.
    run_gen: Cell<u64>,
    open_with_gen: Cell<u64>,
    clip_gen: Cell<u64>,
    cfg: RefCell<Config>,
    data: RefCell<Data>,
    here: RefCell<Here>,
    history: RefCell<History>,
    open: RefCell<Open>,
    shown: RefCell<Vec<Item>>,
    selected: Cell<usize>,
    prev_selected: Cell<Option<(ActiveView, usize)>>,
    active_view: Cell<ActiveView>,
    scroll_queued: Cell<bool>,
    /// The list is a new one: bring its selected row into view.
    scroll_due: Cell<bool>,
    row_slots: RefCell<Vec<RowSlot>>,
    symbols_grid: RefCell<SymbolsGrid>,
    symbol_inspector: RefCell<SymbolInspector>,
    apps_grid: RefCell<AppsGrid>,
    /// The tiles on show, when the rows are drawn as tiles.
    tiles: RefCell<Option<TileView>>,
    /// Tiles the typed text does not match.
    off: RefCell<Vec<bool>>,
    /// Text was typed since the tiles were last drawn.
    typed: Cell<bool>,
    /// What the Switchyard screen says around its tiles, and what the tiles
    /// on show were built with.
    yard_head: RefCell<YardHead>,
    built_head: RefCell<Option<YardHead>>,
    /// The Switchyard screen asks again while it is open.
    ticking: Cell<bool>,
    /// Logbook asks again once a second only while open and recording.
    lb_ticking: Cell<bool>,
    /// The box's width now.
    width: Cell<f64>,
    /// Enter is down: a press now is the key repeating.
    enter_down: Cell<bool>,
    /// Last Ctrl+<char> pressed while held down, to ignore key repeat.
    ctrl_key_down: Cell<Option<char>>,
    again: RefCell<Again>,
    /// What decides the rows on show, and since when.
    rows_key: RefCell<String>,
    rows_since: Cell<Instant>,
    /// The selection was moved by hand since the rows were asked for.
    anchored: Cell<bool>,
    /// The rows on show answer an earlier query while a search runs, and the
    /// key that waits for the right ones.
    stale: Cell<bool>,
    waiting_key: Cell<Option<Key>>,
    /// The latest search off the main thread, running and done.
    find_gen: Arc<AtomicU64>,
    finding: RefCell<String>,
    found: RefCell<Found>,
    transcripts: Arc<std::sync::Mutex<TranscriptCache>>,
    yard_asking: Cell<bool>,
    thumb_loader: Rc<ThumbLoader>,
    thumb_gen: Cell<u64>,
    thumbs: RefCell<ThumbCache>,
    thumb_pending: RefCell<HashMap<PathBuf, Vec<glib::WeakRef<gtk::Picture>>>>,
    icon_has_cache: RefCell<HashMap<String, bool>>,
    files_gen: Arc<AtomicU64>,
    files_worker: RefCell<Option<std::sync::mpsc::Sender<FileJob>>>,
    /// `(index_ver, query, limit, rows)` for Mode::Files.
    files_result: RefCell<(u64, String, usize, Vec<Item>)>,
    /// The mixed box's file rows: `(index_ver, query, rows)`.
    mixed_files: RefCell<(u64, String, Vec<Item>)>,
    /// Currently dispatched file search `(mixed, index_ver, query, limit)`.
    files_inflight: RefCell<Option<(bool, u64, String, usize)>>,
    files_timer: RefCell<Option<glib::SourceId>>,
    files_timer_query: RefCell<Option<String>>,
    share_check_timer: RefCell<Option<glib::SourceId>>,
    share_check_seq: Cell<u64>,
    share_check_inflight: Cell<Option<u64>>,
    cwd_gen: Cell<u64>,
    cwd_asked: Cell<bool>,
    render_queued: Cell<bool>,
    suppress_changed: Cell<bool>,
    clip_filter: Cell<ClipFilter>,
    clip_counts: Cell<(usize, usize, usize, usize)>,
    sym_group: Cell<SymbolGroup>,
    app_letter: RefCell<Option<String>>,
    note_folder: RefCell<Option<String>>,
    logbook_filter: Cell<LogbookFilter>,
    memory_source: Cell<MemorySource>,
    memory_project: RefCell<Option<String>>,
    window_mode: bool,
    project_bar: gtk::Box,
    project_bar_key: RefCell<Vec<(String, usize, Option<String>)>>,
    /// Latest note hits parallel to `shown` in Notes mode.
    shown_doc_hits: RefCell<Vec<DocHit>>,
    /// Latest memory hits indexed by item id for preview lookup.
    shown_memory_hits: RefCell<HashMap<String, MemoryHit>>,
    /// Latest capture plan for preview.
    cur_capture: RefCell<Option<CapturePlan>>,
    /// Symbols parallel to `shown` when on the Symbols screen.
    shown_symbols: RefCell<Vec<Symbol>>,
    /// Last rendered mode, for preview/highlight/rail updates without full rebuilds.
    cur_mode: Cell<Mode>,
    /// Last typed text (without prefix) for fuzzy highlight markup.
    cur_query: RefCell<String>,
    highlighter: RefCell<matcher::Highlighter>,
    hl_idx_buf: RefCell<Vec<usize>>,
    hl_runs_buf: RefCell<Vec<(usize, usize)>>,
    rail_state: RailState,
    subbar_state: RefCell<SubbarState>,
    last_cards: RefCell<Vec<(String, String, String, &'static str)>>,
    card_heads: RefCell<Vec<String>>,

    top: gtk::Box,
    entry: gtk::Entry,
    chip: gtk::Label,
    count_label: gtk::Label,
    rail: gtk::Box,
    subbar: gtk::Box,
    notice: Notice,
    banner: gtk::Label,
    cards: gtk::Box,
    list: gtk::Box,
    rows_box: gtk::Box,
    empty_lbl: gtk::Label,
    tiles_box: gtk::Box,
    scroller: gtk::ScrolledWindow,
    preview: Rc<Preview>,
    footer: KeyFooter,
}

fn ask<F>(pool: &WorkerPool, tx: &async_channel::Sender<Msg>, f: F)
where
    F: FnOnce() -> Vec<Part> + Send + 'static,
{
    let tx = tx.clone();
    pool.spawn(move || {
        for p in f() {
            let _ = tx.send_blocking(Msg::Part(p));
        }
    });
}

enum HistoryMsg {
    Save(History),
    Flush(std::sync::mpsc::SyncSender<()>),
}

#[derive(Clone)]
pub struct HistorySaver(std::sync::mpsc::Sender<HistoryMsg>);

impl HistorySaver {
    fn send(&self, history: History) {
        let _ = self.0.send(HistoryMsg::Save(history));
    }

    pub fn flush(&self) {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        if self.0.send(HistoryMsg::Flush(tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_millis(500));
        }
    }
}

fn start_history_saver() -> HistorySaver {
    let (tx, rx) = std::sync::mpsc::channel::<HistoryMsg>();
    std::thread::spawn(move || {
        let mut latest: Option<History> = None;
        while let Ok(msg) = rx.recv() {
            match msg {
                HistoryMsg::Save(h) => {
                    latest = Some(h);
                    let mut flushers = Vec::new();
                    while let Ok(next) = rx.try_recv() {
                        match next {
                            HistoryMsg::Save(h2) => latest = Some(h2),
                            HistoryMsg::Flush(done) => flushers.push(done),
                        }
                    }
                    if let Some(h) = latest.take() {
                        let _ = h.save(&paths::history_file());
                    }
                    for done in flushers {
                        let _ = done.send(());
                    }
                }
                HistoryMsg::Flush(done) => {
                    if let Some(h) = latest.take() {
                        let _ = h.save(&paths::history_file());
                    }
                    let _ = done.send(());
                }
            }
        }
    });
    HistorySaver(tx)
}

impl Board {
    pub fn new(
        app: &gtk::Application,
        tx: async_channel::Sender<Msg>,
        plain: bool,
        window_mode: bool,
    ) -> Rc<Board> {
        let (cfg, problem) = Config::load();
        let width = if window_mode {
            cfg.board.width.max(1380.0)
        } else {
            cfg.board.width
        };

        let entry = gtk::Entry::new();
        entry.add_css_class("search");
        entry.set_hexpand(true);
        let chip = label("", &["chip"]);
        chip.set_valign(gtk::Align::Center);
        chip.set_visible(false);
        let count_label = label("", &["qcount"]);
        count_label.set_valign(gtk::Align::Center);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        top.add_css_class("query");
        top.append(&chip);
        top.append(&entry);
        top.append(&count_label);

        let rail = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        rail.add_css_class("rail");

        let subbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        subbar.add_css_class("subbar");
        subbar.set_visible(false);

        let project_bar = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        project_bar.add_css_class("subbar");
        project_bar.add_css_class("projectbar");
        project_bar.set_visible(false);

        let notice = Notice::new();
        if let Some(p) = &problem {
            notice.set_standing(Some((&format!("{p}; the defaults run"), NoticeTone::Error)));
        }
        let banner = label("", &["strip", "caution", "banner"]);
        banner.set_visible(false);
        banner.set_wrap(true);

        let cards = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        cards.add_css_class("cards");
        cards.set_homogeneous(true);
        cards.set_visible(false);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
        list.add_css_class("rows");
        list.set_valign(gtk::Align::Start);

        let rows_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let empty_lbl = label("", &["empty", "dim"]);
        empty_lbl.set_wrap(true);
        empty_lbl.set_visible(false);
        rows_box.append(&empty_lbl);

        let tiles_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        tiles_box.set_visible(false);

        let weak_board: Rc<RefCell<Option<std::rc::Weak<Board>>>> = Rc::new(RefCell::new(None));
        let wb_sym = weak_board.clone();
        let symbols_grid = RefCell::new(SymbolsGrid::new(move |i, presses| {
            if let Some(d) = wb_sym.borrow().as_ref().and_then(|w| w.upgrade()) {
                if presses > 1 {
                    d.click(i, Key::Enter, presses);
                } else {
                    d.select(i);
                }
            }
        }));
        let wb_apps = weak_board.clone();
        let apps_grid = RefCell::new(AppsGrid::new(move |i, ctrl, presses| {
            if let Some(d) = wb_apps.borrow().as_ref().and_then(|w| w.upgrade()) {
                d.click(i, if ctrl { Key::CtrlEnter } else { Key::Enter }, presses);
            }
        }));
        list.append(&rows_box);
        list.append(symbols_grid.borrow().widget());
        list.append(apps_grid.borrow().widget());
        list.append(&tiles_box);

        let scroller = gtk::ScrolledWindow::new();
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroller.set_propagate_natural_height(!window_mode);
        if window_mode {
            scroller.set_min_content_height(320);
        } else {
            scroller.set_max_content_height(LIST_HEIGHT);
        }
        scroller.set_min_content_width(420);
        scroller.set_child(Some(&list));
        scroller.set_hexpand(true);
        scroller.set_vexpand(true);

        let thumb_loader = Rc::new(ThumbLoader::new(tx.clone()));
        let wb_mode = weak_board.clone();
        let preview = Rc::new(Preview::new(
            thumb_loader.clone(),
            tx.clone(),
            move |m: Mode| {
                if let Some(d) = wb_mode.borrow().as_ref().and_then(|w| w.upgrade()) {
                    d.enter(m);
                }
            },
        ));
        preview.set_window_mode(window_mode);
        let wb_act = weak_board.clone();
        let symbol_inspector = RefCell::new(SymbolInspector::new(move |k: Key| {
            if let Some(d) = wb_act.borrow().as_ref().and_then(|w| w.upgrade()) {
                d.act_on_selected(k, false);
            }
        }));
        preview
            .symbol_container()
            .append(symbol_inspector.borrow().widget());
        let content_row = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        content_row.set_vexpand(true);
        content_row.append(&scroller);
        content_row.append(preview.widget());

        let footer = KeyFooter::new();

        let panel = gtk::Box::new(gtk::Orientation::Vertical, 10);
        panel.add_css_class("panel");
        panel.append(&top);
        panel.append(&rail);
        panel.append(&subbar);
        panel.append(&project_bar);
        panel.append(notice.widget());
        panel.append(&banner);
        panel.append(&cards);
        panel.append(&content_row);
        panel.append(footer.widget());

        let drawer = Drawer::new(
            app,
            &panel,
            Options {
                width,
                max_height: MAX_HEIGHT_SHARE,
                scrim: if window_mode { Scrim::Off } else { scrim(&cfg) },
                ..if plain {
                    Options {
                        layer: false,
                        join_drawers: false,
                        plain_size: if window_mode {
                            (1380, 860)
                        } else {
                            (cfg.board.width as i32, 760)
                        },
                        ..Options::new(
                            "concourse",
                            if window_mode {
                                "Concourse Memory"
                            } else {
                                "Concourse"
                            },
                        )
                    }
                } else {
                    Options::new("concourse", "Concourse")
                }
            },
        );
        if window_mode {
            drawer.window().add_css_class("window-mode");
            drawer.window().set_resizable(true);
            panel.add_css_class("window-mode");
        }
        bar_anchor::look::install(
            drawer.window(),
            "concourse",
            APP_CSS,
            Some(paths::config_dir().join("style.css")),
        );

        let mut rail_btns: Vec<gtk::Button> = Vec::with_capacity(RAIL_TABS.len());
        let mut yard_dot = label("●", &["ralert"]);
        let mut lb_dot = label("●", &["ralert"]);
        yard_dot.set_visible(false);
        lb_dot.set_visible(false);
        for (m, name, pfx) in RAIL_TABS {
            let btn = gtk::Button::new();
            btn.set_focusable(false);
            btn.set_focus_on_click(false);
            btn.add_css_class("rtab");
            let inner = gtk::Box::new(gtk::Orientation::Horizontal, 5);
            if m == Mode::Yard {
                yard_dot = label("●", &["ralert"]);
                yard_dot.set_visible(false);
                inner.append(&yard_dot);
            } else if m == Mode::Transcripts {
                lb_dot = label("●", &["ralert"]);
                lb_dot.set_visible(false);
                inner.append(&lb_dot);
            }
            inner.append(&label(name, &[]));
            if !pfx.is_empty() {
                inner.append(&label(pfx, &["rpfx"]));
            }
            btn.set_child(Some(&inner));
            let wb_tab = weak_board.clone();
            btn.connect_clicked(move |_| {
                if let Some(d) = wb_tab.borrow().as_ref().and_then(|w| w.upgrade()) {
                    d.enter(m);
                }
            });
            rail.append(&btn);
            rail_btns.push(btn);
        }
        let rail_state = RailState {
            buttons: rail_btns.try_into().unwrap(),
            yard_dot,
            lb_dot,
            last_active: Cell::new(None),
            last_yard_failed: Cell::new(false),
            last_lb_live: Cell::new(false),
        };

        let tx_daemon = tx.clone();
        let d = Rc::new(Board {
            app: app.clone(),
            drawer,
            tx,
            pool: WorkerPool::new(6),
            history_saver: start_history_saver(),
            daemon_subscribed: Cell::new(false),
            open_epoch: Cell::new(0),
            run_gen: Cell::new(0),
            open_with_gen: Cell::new(0),
            clip_gen: Cell::new(0),
            cfg: RefCell::new(cfg),
            data: RefCell::new(Data {
                doc_mixed_at: -1.0,
                ..Data::default()
            }),
            here: RefCell::new(Here::default()),
            history: RefCell::new(History::load(&paths::history_file())),
            open: RefCell::new(Open::default()),
            shown: RefCell::new(vec![]),
            selected: Cell::new(0),
            prev_selected: Cell::new(None),
            active_view: Cell::new(ActiveView::Rows),
            scroll_queued: Cell::new(false),
            scroll_due: Cell::new(false),
            row_slots: RefCell::new(vec![]),
            symbols_grid,
            symbol_inspector,
            apps_grid,
            tiles: RefCell::new(None),
            off: RefCell::new(vec![]),
            yard_head: RefCell::new((vec![], vec![])),
            built_head: RefCell::new(None),
            ticking: Cell::new(false),
            lb_ticking: Cell::new(false),
            width: Cell::new(width),
            typed: Cell::new(false),
            enter_down: Cell::new(false),
            ctrl_key_down: Cell::new(None),
            again: RefCell::new(Again::default()),
            rows_key: RefCell::new(String::new()),
            rows_since: Cell::new(Instant::now()),
            anchored: Cell::new(false),
            stale: Cell::new(false),
            waiting_key: Cell::new(None),
            find_gen: Arc::new(AtomicU64::new(0)),
            finding: RefCell::new(String::new()),
            found: RefCell::new(Found::default()),
            transcripts: Arc::default(),
            yard_asking: Cell::new(false),
            thumb_loader,
            thumb_gen: Cell::new(0),
            thumbs: RefCell::new(ThumbCache::new(ROW_THUMB_CAP)),
            thumb_pending: RefCell::new(HashMap::new()),
            icon_has_cache: RefCell::new(HashMap::new()),
            files_gen: Arc::new(AtomicU64::new(0)),
            files_worker: RefCell::new(None),
            files_result: RefCell::new((0, String::new(), 0, vec![])),
            mixed_files: RefCell::new((0, String::new(), vec![])),
            files_inflight: RefCell::new(None),
            files_timer: RefCell::new(None),
            files_timer_query: RefCell::new(None),
            share_check_timer: RefCell::new(None),
            share_check_seq: Cell::new(0),
            share_check_inflight: Cell::new(None),
            cwd_gen: Cell::new(0),
            cwd_asked: Cell::new(false),
            render_queued: Cell::new(false),
            suppress_changed: Cell::new(false),
            clip_filter: Cell::new(ClipFilter::All),
            clip_counts: Cell::new((0, 0, 0, 0)),
            sym_group: Cell::new(SymbolGroup::All),
            app_letter: RefCell::new(None),
            note_folder: RefCell::new(None),
            logbook_filter: Cell::new(LogbookFilter::All),
            memory_source: Cell::new(MemorySource::All),
            memory_project: RefCell::new(None),
            window_mode,
            project_bar,
            project_bar_key: RefCell::new(vec![]),
            shown_doc_hits: RefCell::new(vec![]),
            shown_memory_hits: RefCell::new(HashMap::new()),
            cur_capture: RefCell::new(None),
            shown_symbols: RefCell::new(vec![]),
            cur_mode: Cell::new(Mode::All),
            cur_query: RefCell::new(String::new()),
            highlighter: RefCell::new(matcher::Highlighter::new("")),
            hl_idx_buf: RefCell::new(vec![]),
            hl_runs_buf: RefCell::new(vec![]),
            rail_state,
            subbar_state: RefCell::new(SubbarState::default()),
            last_cards: RefCell::new(vec![]),
            card_heads: RefCell::new(vec![]),
            top,
            entry,
            chip,
            count_label,
            rail,
            subbar,
            notice,
            banner,
            cards,
            list,
            rows_box,
            empty_lbl,
            tiles_box,
            scroller,
            preview,
            footer,
            #[cfg(test)]
            panel,
        });
        *weak_board.borrow_mut() = Some(Rc::downgrade(&d));
        {
            let theme = gtk::IconTheme::for_display(&WidgetExt::display(d.drawer.window()));
            let w = Rc::downgrade(&d);
            theme.connect_changed(move |_| {
                if let Some(b) = w.upgrade() {
                    b.icon_has_cache.borrow_mut().clear();
                }
            });
        }
        d.connect();
        if !window_mode {
            sources::watch_daemon(tx_daemon);
        }
        d
    }

    pub fn drawer(&self) -> &Rc<Drawer> {
        &self.drawer
    }

    pub fn history_saver(&self) -> HistorySaver {
        self.history_saver.clone()
    }

    fn connect(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.entry.connect_changed(move |_| {
            if let Some(d) = w.upgrade() {
                if d.suppress_changed.get() {
                    return;
                }
                if d.view() == View::List {
                    d.selected.set(0);
                }
                d.typed.set(true);
                d.waiting_key.set(None);
                d.again.borrow_mut().reset();
                d.render();
            }
        });
        // The chip steps out of a mode, as Backspace does, for a mouse.
        let click = gtk::GestureClick::new();
        let w = Rc::downgrade(self);
        click.connect_released(move |_, _, _, _| {
            if let Some(d) = w.upgrade() {
                if d.open.borrow().open_with.is_some() {
                    d.leave_open_with();
                } else if d.open.borrow().acts_of.is_some() {
                    d.toggle_acts();
                } else {
                    d.enter(Mode::All);
                }
            }
        });
        self.chip.add_controller(click);
        self.chip.set_cursor_from_name(Some("pointer"));
        self.chip.set_tooltip_text(Some("Back"));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        keys.connect_key_pressed(move |ctl, key, _, mods| {
            let Some(d) = w.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let done = d.key(key, mods);
            if done == glib::Propagation::Proceed && d.types(key, mods) {
                // Text selected in the preview took the focus: typing still
                // searches.
                d.entry.grab_focus_without_selecting();
                if d.entry.delegate().is_some_and(|text| ctl.forward(&text)) {
                    return glib::Propagation::Stop;
                }
            }
            done
        });
        let w = Rc::downgrade(self);
        keys.connect_key_released(move |_, key, _, _| {
            if let Some(d) = w.upgrade() {
                if matches!(
                    key,
                    gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter
                ) {
                    d.enter_down.set(false);
                }
                if matches!(key, gdk::Key::Control_L | gdk::Key::Control_R)
                    || key
                        .to_lower()
                        .to_unicode()
                        .is_some_and(|c| d.ctrl_key_down.get() == Some(c))
                {
                    d.ctrl_key_down.set(None);
                }
                if matches!(key, gdk::Key::Alt_L | gdk::Key::Alt_R)
                    && d.open.borrow().alt_tab
                    && d.drawer.is_open()
                {
                    d.activate(Key::Enter, false);
                }
            }
        });
        self.drawer.window().add_controller(keys);

        let w = Rc::downgrade(self);
        self.drawer.on_close(move |_| {
            if let Some(d) = w.upgrade() {
                d.closed();
                if d.window_mode {
                    d.history_saver.flush();
                    d.app.quit();
                }
            }
        });
        let w = Rc::downgrade(self);
        self.drawer.on_hidden(move || {
            if let Some(d) = w.upgrade() {
                d.trim_rows();
            }
        });
        self.linger();
    }

    // ------------------------------------------------------------ messages

    pub fn handle(self: &Rc<Self>, msg: Msg) {
        match msg {
            Msg::OtherDrawerOpened => {
                self.drawer.close(Close::OtherDrawer);
            }
            Msg::Cmd(cmd, stream) => self.command(cmd, stream),
            Msg::Part(p) => self.part(p),
            Msg::DaemonEvent(opt) => self.daemon_event(opt),
            Msg::PreviewReady { epoch, data } => {
                if self.preview.apply_io_ready(epoch, data) && self.drawer.is_open() {
                    self.update_preview();
                }
            }
            Msg::WindowsRefreshed(windows) => {
                self.here.borrow_mut().windows = windows;
                if self.drawer.is_open() {
                    self.schedule_render();
                }
            }
            Msg::FilesSearched {
                epoch,
                mixed,
                index_ver,
                text,
                limit,
                rows,
            } => {
                if epoch != self.files_gen.load(Ordering::Acquire) {
                    return;
                }
                self.files_inflight.borrow_mut().take();
                if mixed {
                    *self.mixed_files.borrow_mut() = (index_ver, text, rows);
                } else {
                    *self.files_result.borrow_mut() = (index_ver, text, limit, rows);
                }
                if self.drawer.is_open()
                    && ((mixed && self.cur_mode.get() == Mode::All)
                        || (!mixed && self.cur_mode.get() == Mode::Files))
                {
                    self.schedule_render();
                }
            }
            Msg::ThumbReady {
                epoch,
                path,
                preview,
                img,
            } => {
                if preview {
                    if self.preview.apply_thumb(epoch, path, img) && self.drawer.is_open() {
                        self.update_preview();
                    }
                } else {
                    self.apply_thumb(epoch, path, img);
                }
            }
            Msg::Cwd(epoch, cwd) => {
                if epoch != self.cwd_gen.get() {
                    return;
                }
                let changed = self.open.borrow().cwd != cwd;
                self.open.borrow_mut().cwd = cwd;
                if changed {
                    self.files_gen.fetch_add(1, Ordering::AcqRel);
                    self.files_inflight.borrow_mut().take();
                    self.files_result.borrow_mut().2 = 0;
                    let mut mixed = self.mixed_files.borrow_mut();
                    mixed.1.clear();
                    mixed.2.clear();
                }
                if changed
                    && self.drawer.is_open()
                    && matches!(self.cur_mode.get(), Mode::Files | Mode::Add | Mode::All)
                {
                    self.schedule_render();
                }
            }
            Msg::OpenWithReady {
                epoch,
                token,
                mime,
                current_default,
            } => {
                if epoch != self.open_epoch.get() {
                    return;
                }
                let updated = {
                    let mut o = self.open.borrow_mut();
                    if let Some(ow) = o.open_with.as_mut()
                        && ow.token == token
                    {
                        ow.mime = mime;
                        ow.current_default = current_default;
                        ow.loading = false;
                        true
                    } else {
                        false
                    }
                };
                if updated && self.drawer.is_open() {
                    self.render();
                }
            }
            Msg::DefaultSet {
                epoch,
                token,
                mime,
                desktop_id,
                app_name,
                result,
            } => {
                if let Err(e) = &result {
                    eprintln!("concourse-board: defaults set {mime} {desktop_id}: {e}");
                }
                if epoch != self.open_epoch.get() {
                    return;
                }
                self.open.borrow_mut().busy = false;
                match result {
                    Ok((warning, resolved)) => {
                        let next_def = resolved.or_else(|| warning.is_none().then_some(desktop_id));
                        if let Some(ow) = self.open.borrow_mut().open_with.as_mut()
                            && ow.token == token
                        {
                            ow.current_default = next_def;
                        }
                        if let Some(w) = warning {
                            self.notice.flash(
                                &format!("Set default, warning: {w}"),
                                NoticeTone::Error,
                                NoticeTone::Error.lasts(),
                            );
                        } else {
                            self.notice.flash(
                                &format!("Default for {mime} set to {app_name}"),
                                NoticeTone::Info,
                                NoticeTone::Info.lasts(),
                            );
                        }
                    }
                    Err(e) => {
                        self.notice.flash(
                            &format!("Cannot set default: {e}"),
                            NoticeTone::Error,
                            NoticeTone::Error.lasts(),
                        );
                    }
                }
                if self.drawer.is_open() {
                    let prev_idx = self.selected.get();
                    let prev_id = self.shown.borrow().get(prev_idx).map(|it| it.id.clone());
                    self.render();
                    let idx =
                        rows::reselect_index(&self.shown.borrow(), prev_id.as_deref(), prev_idx);
                    if idx != self.selected.get() {
                        self.select(idx);
                    } else {
                        self.footer_hints();
                    }
                }
            }
            Msg::Ran(epoch, r) => {
                let r = r.map_err(|e| {
                    if e.is_empty() {
                        "it failed and said nothing".to_string()
                    } else {
                        e
                    }
                });
                // Another open is not this row's to close or to write on.
                if epoch != self.run_gen.get() {
                    if let Err(e) = r {
                        act::notify(&e);
                    }
                    return;
                }
                self.open.borrow_mut().busy = false;
                match r {
                    Ok(()) => {
                        self.drawer.close(Close::Asked);
                    }
                    Err(e) => {
                        self.notice
                            .flash(&e, NoticeTone::Error, NoticeTone::Error.lasts());
                        self.footer_hints();
                    }
                }
            }
            Msg::LeaveAsks(epoch, what, ask) => {
                if epoch != self.run_gen.get() {
                    return;
                }
                self.open.borrow_mut().busy = false;
                if let Action::Again { warn, then } = ask
                    && let Action::Leave { shown, .. } = *then
                {
                    self.open.borrow_mut().leave_asks = Some((what.clone(), warn.clone(), shown));
                    let mut again = self.again.borrow_mut();
                    again.reset();
                    again.press(&what, Instant::now());
                    drop(again);
                    self.ask_again(&warn);
                }
                self.footer_hints();
            }
            Msg::Found(epoch, found) => {
                if epoch != self.find_gen.load(Ordering::Acquire) {
                    return;
                }
                *self.found.borrow_mut() = found;
                if self.drawer.is_open() {
                    self.schedule_render();
                }
            }
            Msg::ShareCheck(epoch, token, s) => {
                if self.share_check_inflight.get() != Some(token) {
                    return;
                }
                self.share_check_inflight.set(None);
                if epoch != self.open_epoch.get() || !self.drawer.is_open() {
                    return;
                }
                let verdict = s.as_ref().map(|st| st.share);
                self.data.borrow_mut().state = s;
                let (_, action) = self.open.borrow_mut().privacy.on_share_check(verdict);
                self.apply_check_action(action, epoch);
                self.render();
            }
            Msg::ConfigChanged => {
                let (cfg, problem) = Config::load();
                match problem {
                    Some(p) => self.notice.set_standing(Some((
                        &format!("{p}; the last good config runs"),
                        NoticeTone::Error,
                    ))),
                    None => {
                        self.notice.set_standing(None);
                        self.drawer
                            .set_geometry(cfg.board.width, MAX_HEIGHT_SHARE, 8.0);
                        self.drawer.set_scrim(scrim(&cfg));
                        self.width.set(cfg.board.width);
                        self.cancel_files_timer();
                        self.files_gen.fetch_add(1, Ordering::AcqRel);
                        self.files_inflight.borrow_mut().take();
                        self.files_result.borrow_mut().2 = 0;
                        {
                            let mut mixed = self.mixed_files.borrow_mut();
                            mixed.1.clear();
                            mixed.2.clear();
                        }
                        {
                            let mut d = self.data.borrow_mut();
                            d.rebuild_repo_rows(&cfg);
                            d.doc_mixed_at = -1.0;
                            if d.symbols
                                .as_ref()
                                .is_some_and(|b| b.paste != cfg.clip.paste)
                            {
                                d.asked.remove("symbols");
                            }
                        }
                        *self.cfg.borrow_mut() = cfg;
                        self.linger();
                    }
                }
            }
        }
    }

    fn schedule_render(self: &Rc<Self>) {
        if self.render_queued.replace(true) {
            return;
        }
        let w = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(d) = w.upgrade() {
                d.render_queued.set(false);
                if d.drawer.is_open() {
                    d.render();
                }
            }
        });
    }

    fn cancel_share_check(&self) {
        if let Some(id) = self.share_check_timer.borrow_mut().take() {
            id.remove();
        }
        self.share_check_inflight.set(None);
    }

    fn apply_check_action(self: &Rc<Self>, action: CheckAction, epoch: u64) {
        match action {
            CheckAction::Schedule => self.schedule_share_check(epoch),
            CheckAction::Cancel => self.cancel_share_check(),
            CheckAction::None => {}
        }
    }

    fn schedule_share_check(self: &Rc<Self>, epoch: u64) {
        if self.share_check_timer.borrow().is_some() || self.share_check_inflight.get().is_some() {
            return;
        }
        let w = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(
            Duration::from_secs_f64(concourse_core::share::PROBE_SECS),
            move || {
                let Some(d) = w.upgrade() else { return };
                d.share_check_timer.borrow_mut().take();
                if !d.drawer.is_open() || d.open_epoch.get() != epoch {
                    return;
                }
                let token = d.share_check_seq.get().wrapping_add(1);
                d.share_check_seq.set(token);
                d.share_check_inflight.set(Some(token));
                let tx = d.tx.clone();
                std::thread::spawn(move || {
                    let s = sources::daemon_state(&Request::State);
                    let _ = tx.send_blocking(Msg::ShareCheck(epoch, token, s));
                });
            },
        );
        *self.share_check_timer.borrow_mut() = Some(id);
    }

    fn cancel_files_timer(&self) {
        if let Some(id) = self.files_timer.borrow_mut().take() {
            id.remove();
        }
        self.files_timer_query.borrow_mut().take();
    }

    fn daemon_event(self: &Rc<Self>, opt: Option<State>) {
        match opt {
            Some(s) => {
                self.daemon_subscribed.set(true);
                let verdict = s.share;
                let changed = {
                    let mut d = self.data.borrow_mut();
                    let rebuilt = s.indexed_at != d.files_built && d.files.is_some();
                    let clips_changed = Some(s.clips) != d.state.as_ref().map(|x| x.clips);
                    let state_changed = d.state.as_ref() != Some(&s);
                    d.state = Some(s);
                    d.asked.insert("daemon", Instant::now());
                    if rebuilt {
                        d.asked.remove("files");
                    }
                    if clips_changed {
                        d.asked.remove("clips");
                    }
                    state_changed
                };
                if self.drawer.is_open() {
                    let (hide_changed, action) = self
                        .open
                        .borrow_mut()
                        .privacy
                        .on_daemon_event(Some(verdict));
                    self.apply_check_action(action, self.open_epoch.get());
                    if hide_changed {
                        self.render();
                    } else if changed {
                        self.schedule_render();
                    }
                }
            }
            None => {
                self.daemon_subscribed.set(false);
                self.data.borrow_mut().state = None;
                if self.drawer.is_open() {
                    let (_, action) = self.open.borrow_mut().privacy.on_daemon_event(None);
                    self.apply_check_action(action, self.open_epoch.get());
                    self.render();
                }
            }
        }
    }

    fn part(self: &Rc<Self>, p: Part) {
        let used = part_used_in(&p, self.cur_mode.get())
            || (matches!(p, Part::Apps { .. }) && self.open.borrow().open_with.is_some());
        let cfg = self.cfg.borrow().clone();
        let now = time::now();
        let mut daemon_check: Option<(bool, CheckAction)> = None;
        let changed = {
            let mut d = self.data.borrow_mut();
            match p {
                Part::Apps {
                    rows,
                    entries,
                    mime_db,
                } => {
                    let ch = d.apps != rows
                        || d.desktop_entries.as_deref().map(Vec::as_slice)
                            != Some(entries.as_slice());
                    d.desktop_entries = Some(entries);
                    d.mime_db = Some(mime_db);
                    if d.apps != rows {
                        d.all_apps_rows = rows::all_apps(&rows);
                        d.app_letters = rows::app_letters(&rows);
                        d.apps = rows;
                    }
                    ch
                }
                Part::Binds(v) => {
                    if d.binds == v {
                        false
                    } else {
                        d.binds = v;
                        true
                    }
                }
                Part::YardAll { tasks, summary } => {
                    self.yard_asking.set(false);
                    let quiet = tasks.is_none();
                    let mut ch = d.yard_quiet != quiet;
                    d.yard_quiet = quiet;
                    if !quiet {
                        d.yard_heard = Some(now);
                    }
                    if let Some(t) = tasks
                        && d.yard != t
                    {
                        d.yard = t;
                        d.rebuild_repo_rows(&cfg);
                        ch = true;
                    }
                    if let Some(s) = summary
                        && d.summary.as_ref() != Some(&s)
                    {
                        d.running = s.running();
                        d.summary = Some(s);
                        ch = true;
                    }
                    ch
                }
                Part::Cards(v) => {
                    if d.cards == v {
                        false
                    } else {
                        let open: Vec<Card> = v.iter().filter(|c| c.open()).cloned().collect();
                        d.card_rows = rows::cards(&open);
                        d.open_cards = open;
                        d.cards = v;
                        d.rebuild_repo_rows(&cfg);
                        true
                    }
                }
                Part::Repos(v) => {
                    if d.repos == v {
                        false
                    } else {
                        d.repos = v;
                        d.rebuild_repo_rows(&cfg);
                        true
                    }
                }
                Part::Agenda(v) => {
                    if d.agenda == v {
                        false
                    } else {
                        d.agenda = v;
                        true
                    }
                }
                Part::Tannoy(v) => {
                    if d.tannoy == v {
                        false
                    } else {
                        d.tannoy = v;
                        true
                    }
                }
                Part::Tablet(v) => {
                    if d.tablet == v {
                        false
                    } else {
                        d.tablet = v;
                        true
                    }
                }
                Part::Layover(v) => {
                    if d.layover == Some(v) {
                        false
                    } else {
                        d.layover = Some(v);
                        true
                    }
                }
                Part::Preflight(v) => {
                    if d.preflight == v {
                        false
                    } else {
                        d.preflight = v;
                        true
                    }
                }
                Part::Files(v) => {
                    d.files_built = d.state.as_ref().and_then(|s| s.indexed_at);
                    d.files_ver = d.files_ver.wrapping_add(1);
                    d.files = Some(v);
                    true
                }
                Part::Clips(clip_gen, c) => {
                    if clip_gen != self.clip_gen.get() {
                        false
                    } else {
                        let same = d
                            .clip_cache
                            .as_ref()
                            .is_some_and(|old| old.mtime == c.mtime && old.entries == c.entries);
                        d.clip_cache = Some(Arc::new(c));
                        if !same {
                            d.clip_ver += 1;
                        }
                        !same
                    }
                }
                Part::Docs(v) => {
                    let same = d.docs.as_ref() == Some(&v);
                    if !same {
                        d.doc_folders = docs::folders(&v);
                        d.docs = Some(v);
                        d.rebuild_doc_mixed(&cfg, now);
                    }
                    !same
                }
                Part::MemoryStats(st) => {
                    if d.memory_stats.as_ref() == Some(&st) {
                        false
                    } else {
                        d.memory_stats = Some(st);
                        true
                    }
                }
                Part::Symbols(b) => {
                    d.symbols = Some(b);
                    true
                }
                Part::Notifs(v) => {
                    if d.notifs.as_ref() == Some(&v) {
                        false
                    } else {
                        d.notifs = Some(v);
                        true
                    }
                }
                Part::Logbook(v) => {
                    let next = v.map(|b| *b);
                    let quiet = next.is_none();
                    if d.logbook == next && d.logbook_quiet == quiet {
                        false
                    } else {
                        d.logbook = next;
                        d.logbook_quiet = quiet;
                        true
                    }
                }
                Part::Daemon(s) => {
                    let rebuilt =
                        s.as_ref().and_then(|s| s.indexed_at) != d.files_built && d.files.is_some();
                    let clips_changed =
                        s.as_ref().map(|x| x.clips) != d.state.as_ref().map(|x| x.clips);
                    let same = d.state == s;
                    if self.drawer.is_open() {
                        daemon_check = Some(
                            self.open
                                .borrow_mut()
                                .privacy
                                .on_daemon_event(s.as_ref().map(|x| x.share)),
                        );
                    }
                    d.state = s;
                    if rebuilt {
                        d.asked.remove("files");
                    }
                    if clips_changed {
                        d.asked.remove("clips");
                    }
                    !same
                }
            }
        };
        if let Some((hide_changed, action)) = daemon_check {
            self.apply_check_action(action, self.open_epoch.get());
            if hide_changed && self.drawer.is_open() {
                self.render();
                return;
            }
        }
        if changed && used && self.drawer.is_open() {
            self.schedule_render();
        }
    }

    fn command(self: &Rc<Self>, cmd: BoardCmd, stream: UnixStream) {
        match cmd {
            BoardCmd::Toggle {
                mode,
                query,
                alt_tab,
            } => {
                let same = self.open.borrow().base == mode && self.open.borrow().dmenu.is_none();
                if alt_tab && self.drawer.is_open() && self.open.borrow().alt_tab {
                    self.step(1, true);
                    return;
                }
                match self.drawer.toggle(same) {
                    ToggleAction::Hide => {
                        self.drawer.close(Close::Asked);
                    }
                    ToggleAction::Open | ToggleAction::Switch => {
                        // The lamp's click opens clipboard history under it.
                        let lamp = (mode == Mode::Clip && !alt_tab)
                            .then(|| bar_anchor::handoff::read_click(false))
                            .flatten();
                        self.show(mode, &query, alt_tab, None, lamp)
                    }
                    ToggleAction::Ignore => {}
                }
            }
            BoardCmd::Open { mode, query } => self.show(mode, &query, false, None, None),
            BoardCmd::Hide => {
                self.drawer.close(Close::Asked);
            }
            BoardCmd::Dmenu(dm) => self.show(Mode::Dmenu, "", false, Some((dm, stream)), None),
            BoardCmd::Quit => {
                self.history_saver.flush();
                self.drawer.quit(&self.app);
            }
        }
    }

    // ------------------------------------------------------------ open, close

    /// Opens directly in a standalone Tier 5 window (no layer-shell grab or daemon socket).
    pub fn open_standalone(self: &Rc<Self>, mode: Mode, text: &str) {
        self.show(mode, text, false, None, None);
    }

    /// Screenshot mode: opens on `mode` with `text`, waits for the sources,
    /// saves the panel and quits.
    pub fn shoot(
        self: &Rc<Self>,
        out: PathBuf,
        mode: Mode,
        text: &str,
        open_with: Option<PathBuf>,
    ) {
        self.show(mode, "", false, None, None);
        if let Some(path) = open_with {
            let w = Rc::downgrade(self);
            let text = text.to_string();
            glib::timeout_add_local_once(Duration::from_millis(900), move || {
                if let Some(d) = w.upgrade() {
                    let p_s = path.display().to_string();
                    let name = path
                        .file_name()
                        .map_or_else(|| p_s.clone(), |n| n.to_string_lossy().into_owned());
                    let dir = if path.is_dir() {
                        path.clone()
                    } else {
                        path.parent()
                            .map(std::path::Path::to_path_buf)
                            .unwrap_or_default()
                    };
                    let it = Item::new(format!("file:{p_s}"), Source::File, name)
                        .act("open", Key::Enter, Action::spawn(&["xdg-open", &p_s]))
                        .act(
                            "terminal there",
                            Key::CtrlEnter,
                            Action::Terminal {
                                line: String::new(),
                                dir: Some(dir),
                            },
                        )
                        .act(
                            "copy the path",
                            Key::ShiftEnter,
                            Action::Copy {
                                text: p_s,
                                paste: false,
                            },
                        );
                    d.enter_open_with(it);
                }
            });
            if !text.is_empty() {
                let w = Rc::downgrade(self);
                glib::timeout_add_local_once(Duration::from_millis(1600), move || {
                    if let Some(d) = w.upgrade() {
                        d.entry.set_text(&text);
                        d.entry.set_position(-1);
                    }
                });
            }
        } else {
            let w = Rc::downgrade(self);
            let text = text.to_string();
            // The text goes in once the sources have answered, as if typed.
            glib::timeout_add_local_once(Duration::from_millis(1500), move || {
                if let Some(d) = w.upgrade() {
                    d.entry.set_text(&text);
                    d.entry.set_position(-1);
                }
            });
        }
        self.drawer
            .shoot(out, Duration::from_millis(2200), self.app.clone());
    }

    fn show(
        self: &Rc<Self>,
        mode: Mode,
        text: &str,
        alt_tab: bool,
        dmenu: Option<(Dmenu, UnixStream)>,
        lamp: Option<bar_anchor::Anchor>,
    ) {
        self.run_gen.set(self.run_gen.get().wrapping_add(1));
        // A dmenu still waiting gets "nothing" before another takes its place.
        self.answer(None);
        self.cancel_files_timer();
        let fresh = !self.drawer.is_open();
        let (anchor, privacy, check_action) = if fresh {
            self.cancel_share_check();
            let epoch = self.open_epoch.get().wrapping_add(1);
            self.open_epoch.set(epoch);
            let (here, anchor, polled_state) = std::thread::scope(|s| {
                let hh = s.spawn(sources::here);
                let ah = s.spawn(|| bar_anchor::anchor("waybar", BarHint::default(), true));
                let sh = s.spawn(|| {
                    sources::daemon_state_within(
                        &Request::State,
                        Duration::from_millis(SHARE_WAIT_MS),
                    )
                });
                (
                    hh.join().unwrap_or_default(),
                    ah.join().ok().flatten(),
                    sh.join().ok().flatten(),
                )
            });
            *self.here.borrow_mut() = here;
            let (privacy, check_action) =
                OpenPrivacy::on_open(polled_state.as_ref().map(|s| s.share));
            let mut d = self.data.borrow_mut();
            d.notifs_since.clear();
            d.asked.remove("logbook");
            d.asked.remove("preflight");
            d.preflight = None;
            d.asked.remove("docs");
            d.asked.remove("clips");
            d.asked.remove("reindex");
            d.asked.remove("memory");
            d.asked.remove("memory_reindex");
            d.state = polled_state;
            if d.state.is_some() {
                d.asked.insert("daemon", Instant::now());
            }
            self.cwd_asked.set(false);
            (anchor, privacy, check_action)
        } else {
            let anchor = bar_anchor::anchor("waybar", BarHint::default(), true);
            let privacy = self.open.borrow().privacy;
            (anchor, privacy, CheckAction::None)
        };
        let anchor = lamp.or(anchor);
        let dmenu_rows = dmenu
            .as_ref()
            .map(|(dm, _)| rows::lines(&dm.lines))
            .unwrap_or_default();
        {
            let mut o = self.open.borrow_mut();
            let cwd = if fresh { None } else { o.cwd.take() };
            *o = Open {
                base: mode,
                alt_tab,
                dmenu,
                dmenu_rows,
                privacy,
                acts_of: None,
                acts_row: 0,
                open_with: None,
                busy: false,
                cwd,
                leave_asks: None,
            };
        }
        let placeholder = match &self.open.borrow().dmenu {
            Some((dm, _)) if !dm.placeholder.is_empty() => dm.placeholder.clone(),
            _ => mode.placeholder().to_string(),
        };
        self.entry.set_placeholder_text(Some(&placeholder));
        self.again.borrow_mut().reset();
        self.waiting_key.set(None);
        self.rows_key.borrow_mut().clear();
        self.enter_down.set(false);
        self.ctrl_key_down.set(None);
        self.clip_filter.set(ClipFilter::All);
        self.sym_group.set(SymbolGroup::All);
        *self.app_letter.borrow_mut() = None;
        *self.note_folder.borrow_mut() = None;
        self.logbook_filter.set(LogbookFilter::All);
        self.memory_source.set(MemorySource::All);
        *self.memory_project.borrow_mut() = None;
        self.preview.reset(fresh);
        self.scroller.vadjustment().set_value(0.0);
        // Suppress the changed signal so open renders once instead of twice.
        self.suppress_changed.set(true);
        self.entry.set_text(text);
        self.entry.set_position(-1);
        self.suppress_changed.set(false);
        // Alt+Tab starts on the window before this one.
        self.selected.set(usize::from(alt_tab));
        let start_mode = query::parse(text, mode).mode;
        self.cur_mode.set(start_mode);
        self.maybe_ask_cwd(start_mode);
        self.refresh_for(start_mode);
        self.drawer.open(anchor, |_| self.render());
        self.entry.grab_focus();
        if mode == Mode::Yard {
            self.keep_yard_fresh();
        }
        if matches!(mode, Mode::Transcripts | Mode::MarkNote | Mode::All) {
            self.keep_logbook_fresh();
        }
        self.apply_check_action(check_action, self.open_epoch.get());
        if alt_tab && fresh {
            // A quick Alt+Tab (released before the box was up) switches at
            // once.
            let w = Rc::downgrade(self);
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if let Some(d) = w.upgrade()
                    && d.drawer.is_open()
                    && d.open.borrow().alt_tab
                    && !alt_held(d.drawer.window())
                {
                    d.activate(Key::Enter, false);
                }
            });
        }
    }

    fn maybe_ask_cwd(&self, mode: Mode) {
        if self.cwd_asked.get() || !matches!(mode, Mode::All | Mode::Files | Mode::Add) {
            return;
        }
        self.cwd_asked.set(true);
        let pid = self.here.borrow().pid;
        if pid <= 0 {
            return;
        }
        let epoch = self.cwd_gen.get().wrapping_add(1);
        self.cwd_gen.set(epoch);
        let tx = self.tx.clone();
        self.pool.spawn(move || {
            let cwd = sources::leaf_cwd(pid);
            let _ = tx.send_blocking(Msg::Cwd(epoch, cwd));
        });
    }

    fn closed(&self) {
        self.run_gen.set(self.run_gen.get().wrapping_add(1));
        self.open_epoch.set(self.open_epoch.get().wrapping_add(1));
        self.cancel_share_check();
        self.preview.reset(false);
        self.cancel_pending_thumbs();
        self.cwd_gen.set(self.cwd_gen.get().wrapping_add(1));
        self.files_gen.fetch_add(1, Ordering::AcqRel);
        self.files_inflight.borrow_mut().take();
        self.cancel_files_timer();
        self.answer(None);
        self.ctrl_key_down.set(None);
        self.waiting_key.set(None);
        self.find_gen.fetch_add(1, Ordering::AcqRel);
        self.finding.borrow_mut().clear();
        *self.found.borrow_mut() = Found::default();
        let mut o = self.open.borrow_mut();
        o.alt_tab = false;
        o.acts_of = None;
        o.open_with = None;
    }

    fn cancel_pending_thumbs(&self) {
        let next = self.thumb_gen.get().wrapping_add(1);
        self.thumb_gen.set(next);
        self.thumb_loader.set_row_epoch(next);
        self.thumb_pending.borrow_mut().clear();
        self.preview.cancel_pending_thumbs();
    }

    fn evict_thumb(&self, path: &std::path::Path) {
        self.thumbs.borrow_mut().remove(path);
        self.thumb_pending.borrow_mut().remove(path);
        self.preview.evict_thumb(path);
    }

    /// Answers a waiting dmenu: the picked line, or nothing.
    fn answer(&self, pick: Option<usize>) {
        let Some((dm, mut stream)) = self.open.borrow_mut().dmenu.take() else {
            return;
        };
        let picked = Picked {
            line: pick.and_then(|i| dm.lines.get(i).cloned()),
            index: pick,
        };
        let _ = writeln!(stream, "{}", serde_json::to_string(&picked).unwrap());
    }

    /// Leaves after `board.linger` seconds hidden (0: never), or after what
    /// the suite's own config says.
    fn linger(self: &Rc<Self>) {
        if self.window_mode {
            return;
        }
        let secs = self.cfg.borrow().board.linger;
        let saver = self.history_saver.clone();
        self.drawer
            .enable_idle_exit(&self.app, Duration::from_secs(secs), move || {
                saver.flush();
                true
            });
    }

    /// Lets go of the rows a long list left behind.
    fn trim_rows(&self) {
        let mut slots = self.row_slots.borrow_mut();
        while slots.len() > KEEP_SLOTS
            && let Some(s) = slots.pop()
        {
            self.rows_box.remove(&s.section_lbl);
            self.rows_box.remove(&s.row_box);
        }
    }

    /// While the Switchyard screen is open, asks Switchyard again every
    /// [`YARD_TICK`], and redraws so a run's clock moves.
    fn keep_yard_fresh(self: &Rc<Self>) {
        if self.ticking.replace(true) {
            return;
        }
        let w = Rc::downgrade(self);
        glib::timeout_add_local(YARD_TICK, move || {
            let Some(d) = w.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !d.drawer.is_open() || d.open.borrow().base != Mode::Yard {
                d.ticking.set(false);
                return glib::ControlFlow::Break;
            }
            // One question at a time: a Switchyard that hangs gets no queue.
            if d.cfg.borrow().lamps.switchyard
                && paths::have_program("yard")
                && !d.yard_asking.replace(true)
            {
                d.data.borrow_mut().asked.insert("yard", Instant::now());
                ask(&d.pool, &d.tx, || vec![sources::yard()]);
            }
            if d.data.borrow().yard.iter().any(YardTask::busy) {
                d.render();
            }
            glib::ControlFlow::Continue
        });
    }

    /// Asks only the sources required by `mode` when their last answer is old enough.
    fn refresh_for(self: &Rc<Self>, mode: Mode) {
        let cfg = self.cfg.borrow().clone();
        let due = |name: &'static str, secs: u64| -> bool {
            let mut d = self.data.borrow_mut();
            let due = d
                .asked
                .get(name)
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(secs));
            if due {
                d.asked.insert(name, Instant::now());
            }
            due
        };
        if matches!(mode, Mode::Calc | Mode::Run | Mode::Dmenu) {
            return;
        }
        if !self.daemon_subscribed.get() && due("daemon", 1) {
            ask(&self.pool, &self.tx, || vec![sources::daemon()]);
        }
        if matches!(mode, Mode::All | Mode::Apps | Mode::Files) && due("apps", 300) {
            ask(&self.pool, &self.tx, || vec![sources::apps()]);
        }
        if mode == Mode::All && due("binds", 300) {
            ask(&self.pool, &self.tx, || vec![sources::binds()]);
        }
        if matches!(mode, Mode::All | Mode::Files) && due("repos", 120) {
            let c = cfg.clone();
            ask(&self.pool, &self.tx, move || vec![sources::repos(&c)]);
        }
        let l = &cfg.lamps;
        if l.switchyard
            && matches!(mode, Mode::All | Mode::Yard | Mode::Power)
            && paths::have_program("yard")
            && due("yard", 2)
        {
            self.yard_asking.set(true);
            ask(&self.pool, &self.tx, || vec![sources::yard()]);
        }
        if l.waybill
            && matches!(mode, Mode::All | Mode::Add)
            && paths::have_program("waybill")
            && due("cards", 2)
        {
            ask(&self.pool, &self.tx, || {
                sources::cards().into_iter().collect()
            });
        }
        if l.timetable
            && matches!(
                mode,
                Mode::All | Mode::Transcripts | Mode::MarkNote | Mode::Memory
            )
            && paths::have_program("timetable")
            && due("agenda", 120)
        {
            ask(&self.pool, &self.tx, || {
                sources::agenda().into_iter().collect()
            });
        }
        if l.tannoy && mode == Mode::All && paths::have_program("tannoy") && due("tannoy", 2) {
            ask(&self.pool, &self.tx, || vec![sources::tannoy()]);
        }
        if l.tablet && mode == Mode::All && paths::have_program("tablet") && due("tablet", 5) {
            ask(&self.pool, &self.tx, || vec![sources::tablet()]);
        }
        if l.layover
            && matches!(mode, Mode::All | Mode::Power)
            && paths::have_program("layover")
            && due("layover", 5)
        {
            ask(&self.pool, &self.tx, || vec![sources::layover()]);
        }
        if mode == Mode::Power && paths::have_program("lamproom-session") && due("preflight", 2) {
            ask(&self.pool, &self.tx, || {
                vec![Part::Preflight(sources::preflight(Leave::Poweroff))]
            });
        }
        if l.logbook
            && matches!(
                mode,
                Mode::All | Mode::Transcripts | Mode::MarkNote | Mode::Memory | Mode::Power
            )
            && paths::have_program("logbook")
            && due("logbook", 2)
        {
            ask(&self.pool, &self.tx, || vec![sources::logbook()]);
        }
    }

    fn keep_logbook_fresh(self: &Rc<Self>) {
        if self.lb_ticking.replace(true) {
            return;
        }
        let w = Rc::downgrade(self);
        let mut ticks = 0u32;
        glib::timeout_add_local(Duration::from_secs(1), move || {
            let Some(d) = w.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let live = d
                .data
                .borrow()
                .logbook
                .as_ref()
                .is_some_and(|s| s.meeting.is_some() || s.screen.is_some());
            if !d.drawer.is_open() || !live {
                d.lb_ticking.set(false);
                return glib::ControlFlow::Break;
            }
            ticks = ticks.wrapping_add(1);
            if d.cfg.borrow().lamps.logbook && paths::have_program("logbook") {
                if ticks.is_multiple_of(3) {
                    ask(&d.pool, &d.tx, || vec![sources::logbook()]);
                }
                if d.cur_mode.get() == Mode::Transcripts {
                    d.render();
                }
            }
            glib::ControlFlow::Continue
        });
    }

    /// The sources a mode needs that load only when asked.
    fn load_for(self: &Rc<Self>, mode: Mode, text: &str) {
        self.maybe_ask_cwd(mode);
        if mode != self.cur_mode.get() {
            self.refresh_for(mode);
        }
        let cfg = self.cfg.borrow().clone();
        match mode {
            Mode::Files | Mode::All => {
                let missing = self.data.borrow().files.is_none();
                let stale = !self.data.borrow().asked.contains_key("files");
                if mode == Mode::Files || text.chars().count() >= 3 {
                    if missing || stale {
                        self.data.borrow_mut().asked.insert("files", Instant::now());
                        ask(&self.pool, &self.tx, || vec![sources::files()]);
                    }
                    if mode == Mode::Files && !self.data.borrow().asked.contains_key("reindex") {
                        self.data
                            .borrow_mut()
                            .asked
                            .insert("reindex", Instant::now());
                        let fresh = cfg.files.fresh;
                        self.pool.spawn(move || {
                            let _ = sources::daemon_state(&Request::Reindex { fresh });
                        });
                    }
                }
                if mode == Mode::All && text.chars().count() >= 2 && self.first_ask("docs") {
                    let c = cfg.clone();
                    let prev = self.data.borrow().docs.clone();
                    ask(&self.pool, &self.tx, move || vec![sources::docs(&c, prev)]);
                }
            }
            Mode::Clip if self.first_ask("clips") => {
                let clip_gen = self.clip_gen.get();
                let (force, prev_mtime, prev_excerpts) = {
                    let d = self.data.borrow();
                    (
                        d.clip_cache.is_none(),
                        d.clip_cache.as_ref().and_then(|c| c.mtime),
                        d.clip_cache
                            .as_ref()
                            .map(|c| c.excerpts.clone())
                            .unwrap_or_default(),
                    )
                };
                ask(&self.pool, &self.tx, move || {
                    sources::clips_if_changed(clip_gen, prev_mtime, prev_excerpts, force)
                        .into_iter()
                        .collect()
                });
            }
            Mode::Symbols if self.first_ask("symbols") => {
                let c = cfg.clone();
                ask(&self.pool, &self.tx, move || {
                    vec![sources::symbols(crate::emoji::load(), &c)]
                });
            }
            Mode::Notes | Mode::Capture if self.first_ask("docs") => {
                let c = cfg.clone();
                let prev = self.data.borrow().docs.clone();
                ask(&self.pool, &self.tx, move || vec![sources::docs(&c, prev)]);
            }
            Mode::Memory => {
                if cfg.memory.enabled && self.first_ask("memory") {
                    ask(&self.pool, &self.tx, || vec![sources::memory_stats()]);
                }
                if self.first_ask("docs") {
                    let c = cfg.clone();
                    let prev = self.data.borrow().docs.clone();
                    ask(&self.pool, &self.tx, move || vec![sources::docs(&c, prev)]);
                }
                if cfg.lamps.logbook && paths::have_program("logbook") && self.first_ask("logbook")
                {
                    ask(&self.pool, &self.tx, || vec![sources::logbook()]);
                }
                if cfg.memory.enabled && self.first_ask("memory_reindex") {
                    let fresh = cfg.memory.fresh;
                    self.pool.spawn(move || {
                        let _ = sources::daemon_state(&Request::ReindexMemory { fresh });
                    });
                }
            }
            Mode::Notifs => {
                let since = NotifQuery::parse(text).since.unwrap_or_else(|| "1w".into());
                if self.data.borrow().notifs_since != since {
                    self.data.borrow_mut().notifs_since = since.clone();
                    ask(&self.pool, &self.tx, move || vec![sources::notifs(&since)]);
                }
            }
            Mode::Transcripts | Mode::MarkNote
                if cfg.lamps.logbook
                    && paths::have_program("logbook")
                    && self.first_ask("logbook") =>
            {
                ask(&self.pool, &self.tx, || vec![sources::logbook()]);
            }
            _ => {}
        }
    }

    /// True the first time `name` is asked for since it was last let go.
    fn first_ask(&self, name: &'static str) -> bool {
        let mut d = self.data.borrow_mut();
        if d.asked.contains_key(name) {
            return false;
        }
        d.asked.insert(name, Instant::now());
        true
    }

    // ------------------------------------------------------------ rows

    fn seen(&self, now: f64) -> impl Fn(&Item) -> f64 + '_ {
        let h = self.history.borrow();
        let hour = time::hour(now);
        move |it: &Item| h.score_local_at(&it.id, now, hour)
    }

    /// The rows for what is typed, along with the resolved mode and query text.
    fn rows(self: &Rc<Self>) -> (Vec<Item>, Mode, String) {
        self.stale.set(false);
        if let Some(ow) = self.open.borrow().open_with.clone() {
            if ow.loading {
                return (
                    vec![say("Detecting file type…", "")],
                    Mode::All,
                    String::new(),
                );
            }
            let (entries, mime_db) = {
                let d = self.data.borrow();
                (d.desktop_entries.clone(), d.mime_db.clone())
            };
            let (Some(entries), Some(mime_db)) = (entries, mime_db) else {
                return (vec![say("Loading apps…", "")], Mode::All, String::new());
            };
            let list = desktop::handlers_for_mime(
                &entries,
                &mime_db,
                &ow.mime,
                ow.current_default.as_deref(),
            );
            let all = rows::open_with(
                &ow.target,
                &ow.path,
                ow.work_dir.as_deref(),
                &ow.mime,
                &list,
            );
            let q = self.entry.text().trim().to_string();
            if q.is_empty() {
                return (all, Mode::All, String::new());
            }
            let order = matcher::rank(&all, &q, |_| 0.0);
            let mut ranked = Vec::with_capacity(order.len());
            for i in order {
                let mut it = all[i].clone();
                it.section = None;
                ranked.push(it);
            }
            return (ranked, Mode::All, q);
        }
        if let Some(it) = self.open.borrow().acts_of.clone() {
            let rows = it
                .acts
                .iter()
                .map(|a| {
                    Item::new(it.id.clone(), it.source, rows::capitalize(&a.label))
                        .sub(a.key.label())
                        .text_icon("›", Tone::Frost)
                        .act(a.label.clone(), Key::Enter, a.action.clone())
                })
                .collect();
            return (rows, Mode::All, String::new());
        }
        let base = self.open.borrow().base;
        let q = query::parse(&self.entry.text(), base);
        self.load_for(q.mode, &q.text);
        let cfg = self.cfg.borrow().clone();
        let now = time::now();
        let here = self.here.borrow().clone();
        let ctx = Ctx {
            now,
            config: &cfg,
            workspace: here.workspace,
            paste: cfg.clip.paste,
        };
        let max = cfg.board.max_rows.max(5);
        if q.mode == Mode::Symbols {
            let bundle = self.data.borrow().symbols.clone();
            let grp = self.sym_group.get();
            let out = match bundle {
                Some(bundle) => {
                    let visible = bundle.indices(grp);
                    let take_n = max.max(64);
                    let chosen: Vec<usize> = if q.text.is_empty() {
                        visible.iter().copied().take(take_n).collect()
                    } else {
                        matcher::rank_indices_top(&bundle.rows, visible, &q.text, take_n, |_| 0.0)
                    };
                    *self.shown_symbols.borrow_mut() =
                        chosen.iter().map(|&i| bundle.symbols[i].clone()).collect();
                    chosen.into_iter().map(|i| bundle.rows[i].clone()).collect()
                }
                None => {
                    self.shown_symbols.borrow_mut().clear();
                    vec![say("Loading symbols…", "")]
                }
            };
            return (out, q.mode, q.text);
        }
        self.shown_symbols.borrow_mut().clear();
        self.shown_doc_hits.borrow_mut().clear();
        self.shown_memory_hits.borrow_mut().clear();
        *self.cur_capture.borrow_mut() = None;
        if q.mode == Mode::Transcripts {
            let words: Vec<String> = q.text.split_whitespace().map(str::to_lowercase).collect();
            let lb = self.data.borrow().logbook.clone();
            let agenda = self.data.borrow().agenda.clone();
            let quiet = self.data.borrow().logbook_quiet;
            let out = match lb {
                None if quiet => vec![say(
                    "Logbook did not answer",
                    "logbook doctor says what is wrong",
                )],
                None => vec![say("Asking Logbook…", "")],
                Some(st) if q.text.trim().is_empty() => {
                    let rows = rows::logbook_browse(
                        Some(&st),
                        &st.recordings,
                        self.logbook_filter.get(),
                        &agenda,
                        now,
                        &cfg,
                    );
                    if rows.is_empty() {
                        vec![say(
                            "No recordings match this filter",
                            "Pick All or start a meeting recording",
                        )]
                    } else {
                        rows
                    }
                }
                Some(st) => {
                    let mut out = vec![];
                    let filter = self.logbook_filter.get();
                    // Match titles, marks, and briefs first.
                    let browse =
                        rows::logbook_browse(Some(&st), &st.recordings, filter, &agenda, now, &cfg);
                    for it in &browse {
                        let hay = format!("{} {}", it.title, it.sub).to_lowercase();
                        if words.iter().all(|w| hay.contains(w.as_str())) {
                            out.push(it.clone());
                        }
                    }
                    // Then the lines in the transcripts, read off this thread.
                    let recs: Vec<_> = st
                        .recordings
                        .iter()
                        .filter(|r| filter.matches_rec(r) && r.transcript_path.is_some())
                        .cloned()
                        .collect();
                    let key = format!("log:{filter:?}:{}:{}", recs.len(), q.text);
                    let (room, cfg_c) = (max.saturating_sub(out.len()), cfg.clone());
                    let cache = self.transcripts.clone();
                    let lines = self.find(key, move |latest| {
                        let mut hits = vec![];
                        for r in recs {
                            if !latest() {
                                return None;
                            }
                            if hits.len() >= room {
                                break;
                            }
                            let path = r.transcript_path.as_deref().unwrap_or_default();
                            let text = cache.lock().unwrap_or_else(|e| e.into_inner()).get(path);
                            for (n, line) in lamps::transcript_hits(&text, &words, 5) {
                                hits.push((r.clone(), n, line));
                            }
                        }
                        Some(rows::transcripts(&hits, &agenda, &cfg_c))
                    });
                    out.extend(lines);
                    out.truncate(max);
                    if out.is_empty() && self.stale.get() {
                        return (vec![say("Searching transcripts…", "")], q.mode, q.text);
                    }
                    if out.is_empty() {
                        vec![say("No meetings or transcript lines match", "")]
                    } else {
                        out
                    }
                }
            };
            return (out, q.mode, q.text);
        }
        if q.mode == Mode::Memory {
            let mq = MemoryQuery::parse(&q.text, now);
            let eff_source = mq.source.unwrap_or_else(|| self.memory_source.get());
            let proj_ui = self.memory_project.borrow().clone();
            let eff_proj = mq.project.clone().or(proj_ui);
            let mem_limit = if self.window_mode { 80 } else { max };
            let mut out: Vec<Item> = Vec::new();
            let mut sections_used = 0usize;

            let want_db = matches!(
                eff_source,
                MemorySource::All
                    | MemorySource::Claude
                    | MemorySource::Antigravity
                    | MemorySource::T3
            );
            let want_notes = matches!(eff_source, MemorySource::All | MemorySource::Notes);
            let want_logbook = matches!(eff_source, MemorySource::All | MemorySource::Logbook);

            let (db_rows, db_hits) = if want_db {
                let proj_key = eff_proj.as_deref().unwrap_or("");
                let stats_ts = self
                    .data
                    .borrow()
                    .memory_stats
                    .as_ref()
                    .and_then(|s| s.indexed_at)
                    .map(f64::to_bits)
                    .unwrap_or(0);
                let key = format!(
                    "mem:{eff_source:?}:{proj_key}:{stats_ts}:{mem_limit}:{}",
                    q.text
                );
                let mq_c = mq.clone();
                let eff_proj_c = eff_proj.clone();
                let cfg_c = cfg.clone();
                self.find_raw(key, move |_| {
                    let hits = memory::search(
                        &paths::memory_db(),
                        &mq_c,
                        eff_source,
                        eff_proj_c.as_deref(),
                        now,
                        mem_limit,
                    );
                    let rows = rows::memory(&hits, &cfg_c, now);
                    Some((rows, hits))
                })
            } else {
                (Vec::new(), Vec::new())
            };
            let db_len = db_rows.len();
            if !db_hits.is_empty() {
                let mut map = self.shown_memory_hits.borrow_mut();
                for h in db_hits {
                    map.insert(format!("mem:{}:{}", h.session_id, h.seq), h);
                }
            }

            let note_rows = if want_notes {
                let docs_opt = self.data.borrow().docs.clone();
                if let Some(docs) = docs_opt {
                    let note_limit = if eff_source == MemorySource::Notes {
                        mem_limit
                    } else {
                        8
                    };
                    let hits = docs::search(&docs, None, &mq.text, now, note_limit);
                    *self.shown_doc_hits.borrow_mut() = hits.clone();
                    rows::docs(&docs, &hits, &cfg, now)
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };

            let lb_rows = if want_logbook {
                let (lb_opt, agenda) = {
                    let d = self.data.borrow();
                    (d.logbook.clone(), d.agenda.clone())
                };
                if let Some(st) = lb_opt {
                    let browse = rows::logbook_browse(
                        Some(&st),
                        &st.recordings,
                        LogbookFilter::All,
                        &agenda,
                        now,
                        &cfg,
                    );
                    let lb_limit = if eff_source == MemorySource::Logbook {
                        mem_limit
                    } else {
                        6
                    };
                    let words: Vec<String> =
                        mq.text.split_whitespace().map(str::to_lowercase).collect();
                    browse
                        .into_iter()
                        .filter(|it| {
                            if words.is_empty() {
                                return true;
                            }
                            let hay = format!("{} {}", it.title, it.sub).to_lowercase();
                            words.iter().all(|w| hay.contains(w.as_str()))
                        })
                        .take(lb_limit)
                        .collect()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };

            if db_len > 0 {
                sections_used += 1;
            }
            if !note_rows.is_empty() {
                sections_used += 1;
            }
            if !lb_rows.is_empty() {
                sections_used += 1;
            }

            if db_len > 0 {
                for mut it in db_rows {
                    if self.window_mode {
                        it.acts
                            .retain(|a| !matches!(a.action, Action::OpenMemoryWindow { .. }));
                    }
                    if sections_used > 1 {
                        it.section = Some("Agent sessions".into());
                    } else {
                        it.section = None;
                    }
                    out.push(it);
                }
            }
            if !note_rows.is_empty() {
                for mut it in note_rows {
                    if sections_used > 1 {
                        it.section = Some("Notes".into());
                    }
                    out.push(it);
                }
            }
            if !lb_rows.is_empty() {
                for mut it in lb_rows {
                    if sections_used > 1 {
                        it.section = Some("Logbook meetings".into());
                    }
                    out.push(it);
                }
            }

            if out.is_empty() {
                if self.stale.get() {
                    return (vec![say("Searching memory…", "")], q.mode, q.text);
                }
                let has_db = paths::memory_db().is_file();
                if want_db && !has_db {
                    out.push(say(
                        "Memory index not built yet",
                        "Run concourse memory index to index Claude, Antigravity, and T3 sessions",
                    ));
                } else if !q.text.trim().is_empty() {
                    out.push(say(
                        "No sessions, notes, or meetings match",
                        "Try fewer words, or filter with project:<repo> from:<source> after:7d",
                    ));
                } else {
                    out.push(say(
                        "No matching sessions yet",
                        "Switch source or project above, or type to search",
                    ));
                }
            }
            return (out, q.mode, q.text);
        }
        {
            let mut dm = self.data.borrow_mut();
            if dm.docs.is_some() && (dm.doc_mixed_at < 0.0 || (now - dm.doc_mixed_at).abs() >= 30.0)
            {
                dm.rebuild_doc_mixed(&cfg, now);
            }
        }
        let d = self.data.borrow();
        // While Switchyard does not answer, its clocks stand still.
        let yard_ctx = Ctx {
            now: d.yard_heard.filter(|_| d.yard_quiet).unwrap_or(now),
            ..ctx
        };
        let ranked = |items: Vec<Item>, text: &str, seen: bool| -> Vec<Item> {
            let s = self.seen(now);
            let order = matcher::rank_top(&items, text, max, |it| if seen { s(it) } else { 0.0 });
            let mut v: Vec<Option<Item>> = items.into_iter().map(Some).collect();
            order.into_iter().filter_map(|i| v[i].take()).collect()
        };
        let out = match q.mode {
            Mode::All => {
                if let Some(at) = &q.at {
                    ranked(
                        rows::yard_tasks(&d.yard, Some(at), &yard_ctx),
                        &q.text,
                        true,
                    )
                } else {
                    let yard_rows = if cfg.lamps.switchyard {
                        rows::yard_tasks(&d.yard, None, &yard_ctx)
                    } else {
                        vec![]
                    };
                    let verb_rows = rows::verbs(&self.verbs(&d, &cfg, now), &ctx);
                    let power_rows = power::items(&self.power(&d, &cfg));
                    let win_rows = if !q.text.is_empty() {
                        rows::windows_flat(&here.windows, &ctx)
                    } else {
                        vec![]
                    };
                    let mut all_refs: Vec<&Item> = Vec::with_capacity(
                        d.apps.len()
                            + d.binds.len()
                            + yard_rows.len()
                            + d.card_rows.len()
                            + d.repo_rows.len()
                            + d.doc_mixed_rows.len()
                            + verb_rows.len()
                            + power_rows.len()
                            + win_rows.len(),
                    );
                    all_refs.extend(d.apps.iter());
                    all_refs.extend(d.binds.iter());
                    all_refs.extend(yard_rows.iter());
                    if cfg.lamps.waybill {
                        all_refs.extend(d.card_rows.iter());
                    }
                    all_refs.extend(d.repo_rows.iter());
                    if !q.text.is_empty() {
                        all_refs.extend(d.doc_mixed_rows.iter());
                    }
                    all_refs.extend(verb_rows.iter());
                    all_refs.extend(power_rows.iter());
                    all_refs.extend(win_rows.iter());

                    if q.text.trim().is_empty() {
                        // The empty box: what you pick at this time of day,
                        // and what is red.
                        let s = self.seen(now);
                        let mut scored: Vec<(f64, usize)> = all_refs
                            .iter()
                            .enumerate()
                            .map(|(i, it)| (s(it) + it.boost, i))
                            .filter(|(sc, _)| *sc > 0.05)
                            .collect();
                        let cmp = |a: &(f64, usize), b: &(f64, usize)| {
                            b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1))
                        };
                        if scored.len() > 8 {
                            scored.select_nth_unstable_by(8, cmp);
                            scored.truncate(8);
                        }
                        scored.sort_by(cmp);
                        let mut out: Vec<Item> = scored
                            .into_iter()
                            .map(|(_, i)| all_refs[i].clone().section("Recent"))
                            .collect();
                        if !d.apps.is_empty() {
                            out.push(rows::all_apps_row(d.apps.len()));
                        }
                        out
                    } else {
                        let mut out: Vec<Item> = rows::calc_mixed(&q.text).into_iter().collect();
                        let s = self.seen(now);
                        let cands: Vec<(usize, matcher::Candidate<'_>)> = all_refs
                            .iter()
                            .enumerate()
                            .map(|(i, it)| {
                                (
                                    i,
                                    matcher::Candidate {
                                        title: &it.title,
                                        hay: &it.hay,
                                        extra_hay: "",
                                        source: it.source,
                                        boost: it.boost,
                                    },
                                )
                            })
                            .collect();
                        let order = matcher::rank_candidates_slice_top(&cands, &q.text, max, |i| {
                            s(all_refs[i])
                        });
                        out.extend(order.into_iter().map(|i| all_refs[i].clone()));
                        if q.text.chars().count() >= 3 && d.files.is_some() {
                            // Search runs off-thread once typing pauses.
                            // Rows of the index before this one stay until
                            // the new one is searched.
                            let hits = self.mixed_files.borrow();
                            if hits.1 == q.text {
                                out.extend(hits.2.iter().cloned());
                            }
                            let current = hits.0 == d.files_ver && hits.1 == q.text;
                            drop(hits);
                            if !current {
                                let already_inflight = self.files_inflight.borrow().as_ref()
                                    == Some(&(true, d.files_ver, q.text.clone(), MIXED_FILES));
                                if !already_inflight {
                                    self.search_files_later(q.text.clone());
                                }
                            }
                        }
                        out.push(rows::web(&q.text, &cfg));
                        out
                    }
                }
            }
            // All of them, past max_rows: the point is to browse.
            Mode::Apps if q.text.is_empty() => {
                let letter = self.app_letter.borrow().clone();
                match letter {
                    Some(l) => d
                        .all_apps_rows
                        .iter()
                        .filter(|a| a.section.as_deref() == Some(l.as_str()))
                        .cloned()
                        .collect(),
                    None => d.all_apps_rows.clone(),
                }
            }
            Mode::Apps => ranked(d.apps.clone(), &q.text, true),
            Mode::Files => match &d.files {
                Some(index) if !index.is_empty() => {
                    let cached = self.files_result.borrow();
                    if cached.0 == d.files_ver && cached.1 == q.text && cached.2 == max {
                        cached.3.clone()
                    } else {
                        let fallback = if cached.3.is_empty() {
                            vec![say("Searching files…", "")]
                        } else {
                            cached.3.clone()
                        };
                        drop(cached);
                        self.stale.set(true);
                        let work =
                            sources::work_roots(&d.repos, self.open.borrow().cwd.as_deref(), now);
                        self.submit_file_search(FileJobSpec {
                            mixed: false,
                            index: index.clone(),
                            index_ver: d.files_ver,
                            text: q.text.clone(),
                            now,
                            work,
                            limit: max,
                            cfg: cfg.clone(),
                            workspace: here.workspace,
                        });
                        fallback
                    }
                }
                Some(_) => vec![say(
                    "The file index is empty",
                    d.state
                        .as_ref()
                        .and_then(|s| s.index_problem.as_deref())
                        .unwrap_or("concourse reindex builds it, and so does the daemon"),
                )],
                None => vec![say("Reading the file index…", "")],
            },
            Mode::Clip => match &d.clip_cache {
                None => {
                    self.clip_counts.set((0, 0, 0, 0));
                    vec![say("Loading clipboard history…", "")]
                }
                Some(cache) => {
                    let clip_dir = paths::clip_dir();
                    let filter = self.clip_filter.get();
                    let (mut n_all, mut n_img, mut n_lnk, mut n_pin) =
                        (0usize, 0usize, 0usize, 0usize);
                    let mut filtered: Vec<(&concourse_core::clip::Entry, ClipKind)> =
                        Vec::with_capacity(cache.entries.len());
                    for e in cache.entries.iter().filter(|e| e.alive(now)) {
                        n_all += 1;
                        let kind = clip::classify(e, None);
                        if e.kind == Kind::Image {
                            n_img += 1;
                        }
                        if kind == ClipKind::Url {
                            n_lnk += 1;
                        }
                        if e.pinned {
                            n_pin += 1;
                        }
                        if filter.matches(e) {
                            filtered.push((e, kind));
                        }
                    }
                    self.clip_counts.set((n_all, n_img, n_lnk, n_pin));
                    if n_all == 0 {
                        let why = match d.state.as_ref().map(|s| s.recording) {
                            Some(concourse_core::protocol::Recording::Paused) => {
                                "History is paused; concourse clip resume records again"
                            }
                            Some(concourse_core::protocol::Recording::Off) => {
                                "History is off in the config"
                            }
                            _ => "What you copy shows up here",
                        };
                        vec![say("Nothing in clipboard history", why)]
                    } else if filtered.is_empty() {
                        vec![say(
                            "No entries match this filter",
                            "Pick All or clear the filter pill above",
                        )]
                    } else if q.text.is_empty() {
                        let mut order: Vec<usize> = (0..filtered.len()).collect();
                        order.sort_by(|&a, &b| {
                            let ba = if filtered[a].0.pinned { 0.5f64 } else { 0.0 };
                            let bb = if filtered[b].0.pinned { 0.5f64 } else { 0.0 };
                            bb.total_cmp(&ba)
                        });
                        order.truncate(max);
                        let winners: Vec<concourse_core::clip::Entry> =
                            order.into_iter().map(|i| filtered[i].0.clone()).collect();
                        rows::clips(&winners, &clip_dir, &ctx)
                    } else {
                        // Up to 64 KB of each entry is searched: not on the
                        // thread that takes the keys.
                        let key = format!("clip:{}:{filter:?}:{}", d.clip_ver, q.text);
                        let (cache, cfg_c) = (cache.clone(), cfg.clone());
                        let (text, ws) = (q.text.clone(), here.workspace);
                        let out = self.find(key, move |_| {
                            let hits = clip_hits(&cache, filter, &text, max, now);
                            let ctx = Ctx {
                                now,
                                config: &cfg_c,
                                workspace: ws,
                                paste: cfg_c.clip.paste,
                            };
                            Some(rows::clips(&hits, &clip_dir, &ctx))
                        });
                        if out.is_empty() && self.stale.get() {
                            vec![say("Searching…", "")]
                        } else {
                            out
                        }
                    }
                }
            },
            Mode::Windows => {
                if self.open.borrow().alt_tab || !q.text.is_empty() {
                    let v = rows::windows_flat(&here.windows, &ctx);
                    if q.text.is_empty() {
                        v
                    } else {
                        ranked(v, &q.text, false)
                    }
                } else {
                    rows::windows(&here.windows, &ctx)
                }
            }
            Mode::Power => {
                let items = power::screen(&self.power(&d, &cfg));
                // Tiles keep their places; the ones that don't match dim.
                if q.text.is_empty() || self.view() == View::Tiles {
                    items
                } else {
                    let items = items.into_iter().map(|it| Item {
                        section: None,
                        ..it
                    });
                    ranked(items.collect(), &q.text, false)
                }
            }
            Mode::Yard if self.view() == View::Tiles => {
                if d.yard.is_empty() {
                    let (title, sub) = if !(cfg.lamps.switchyard && paths::have_program("yard")) {
                        ("Switchyard is off", "Not installed, or off under [lamps]")
                    } else if d.yard_quiet {
                        (
                            "Switchyard did not answer",
                            "yard doctor says what is wrong",
                        )
                    } else if d.yard_heard.is_none() {
                        ("Asking Switchyard…", "")
                    } else {
                        ("No tasks", "Switchyard has no tasks here")
                    };
                    vec![say(title, sub)]
                } else {
                    let s = yard::screen(&d.yard, d.summary.as_ref(), &yard_ctx);
                    *self.yard_head.borrow_mut() = (s.asides, s.places);
                    s.items
                }
            }
            Mode::Yard => ranked(rows::yard_tasks(&d.yard, None, &yard_ctx), &q.text, true),
            Mode::Notes => match &d.docs {
                Some(docs) => {
                    let folder = self.note_folder.borrow().clone();
                    let hits = docs::search(docs, folder.as_deref(), &q.text, now, max);
                    *self.shown_doc_hits.borrow_mut() = hits.clone();
                    if hits.is_empty() {
                        vec![say(
                            "No notes match",
                            "Try fewer words, pick All above, or use ++ to capture a new note",
                        )]
                    } else {
                        rows::docs(docs, &hits, &cfg, now)
                    }
                }
                None => vec![say("Reading notes…", "")],
            },
            Mode::Capture => match &d.docs {
                Some(docs) => {
                    let plan = capture::parse(&q.text, docs, &cfg.notes, now);
                    let related: Vec<&Doc> = plan
                        .as_ref()
                        .map(|p| {
                            capture::related_docs(&p.body, &p.target, docs, 3)
                                .into_iter()
                                .filter_map(|i| docs.get(i))
                                .collect()
                        })
                        .unwrap_or_default();
                    *self.cur_capture.borrow_mut() = plan.clone();
                    rows::capture(plan.as_ref(), &related, &cfg, now)
                }
                None => {
                    let empty: Vec<Doc> = vec![];
                    let plan = capture::parse(&q.text, &empty, &cfg.notes, now);
                    *self.cur_capture.borrow_mut() = plan.clone();
                    rows::capture(plan.as_ref(), &[], &cfg, now)
                }
            },
            Mode::Notifs => match &d.notifs {
                Some(Ok(notes)) => {
                    let nq = NotifQuery::parse(&q.text);
                    let hits: Vec<Notif> = notes
                        .iter()
                        .filter(|n| nq.matches(n))
                        .take(max)
                        .cloned()
                        .collect();
                    if hits.is_empty() {
                        vec![say(
                            "No notifications match",
                            "!2d shows two days; words must all match",
                        )]
                    } else {
                        rows::notifs(&hits, &ctx)
                    }
                }
                Some(Err(e)) => vec![say("Telegraph did not answer", e)],
                None => vec![say("Asking Telegraph…", "")],
            },
            Mode::MarkNote => {
                let live = d.logbook.as_ref().and_then(|s| s.meeting.as_ref());
                rows::mark_note(&q.text, live)
            }
            Mode::Add => {
                let projects: Vec<String> = {
                    let mut p: Vec<String> = d
                        .open_cards
                        .iter()
                        .filter_map(|c| c.project.clone())
                        .collect();
                    p.sort();
                    p.dedup();
                    p
                };
                let inferred = rows::project_for(self.open.borrow().cwd.as_deref(), &projects);
                rows::new_task(&q.text, inferred.as_deref(), &d.cards)
            }
            Mode::Calc => match rows::calc(&q.text) {
                Some(c) => vec![c],
                None => vec![say(
                    "Type a sum or a conversion",
                    "15% of 80, 72F to C, 255 to hex, 2pm PST to CET",
                )],
            },
            Mode::Run => rows::run_line(&q.text),
            Mode::Symbols | Mode::Transcripts | Mode::Memory => vec![],
            Mode::Dmenu => {
                let o = self.open.borrow();
                let all = &o.dmenu_rows;
                let (mut v, n): (Vec<Item>, usize) = if q.text.is_empty() {
                    (all.iter().take(DMENU_ROWS).cloned().collect(), all.len())
                } else {
                    let order = matcher::rank(all, &q.text, |_| 0.0);
                    let top = order.iter().take(DMENU_ROWS);
                    (top.map(|&i| all[i].clone()).collect(), order.len())
                };
                if n > DMENU_ROWS {
                    v.push(say(
                        &format!("{} more", n - DMENU_ROWS),
                        "Keep typing to narrow them down",
                    ));
                }
                v
            }
        };
        (out, q.mode, q.text)
    }

    /// The rows `job` finds for `key`. It runs on a worker; until it is done
    /// these are the last search's rows of the same kind, and `stale` is set.
    /// `job` gets a check for whether anyone still wants its answer.
    fn find(
        &self,
        key: String,
        job: impl FnOnce(&dyn Fn() -> bool) -> Option<Vec<Item>> + Send + 'static,
    ) -> Vec<Item> {
        self.find_raw(key, move |still| job(still).map(|rows| (rows, vec![])))
            .0
    }

    fn find_raw(
        &self,
        key: String,
        job: impl FnOnce(&dyn Fn() -> bool) -> Option<(Vec<Item>, Vec<MemoryHit>)> + Send + 'static,
    ) -> (Vec<Item>, Vec<MemoryHit>) {
        let found = self.found.borrow();
        if found.key == key {
            return (found.rows.clone(), found.memory_hits.clone());
        }
        self.stale.set(true);
        if *self.finding.borrow() != key {
            self.finding.borrow_mut().clone_from(&key);
            let epoch = self.find_gen.fetch_add(1, Ordering::AcqRel) + 1;
            let (latest, tx) = (self.find_gen.clone(), self.tx.clone());
            let wanted = key.clone();
            self.pool.spawn(move || {
                let still = || latest.load(Ordering::Acquire) == epoch;
                if still()
                    && let Some((rows, memory_hits)) = job(&still)
                {
                    let _ = tx.send_blocking(Msg::Found(
                        epoch,
                        Found {
                            key: wanted,
                            rows,
                            memory_hits,
                        },
                    ));
                }
            });
        }
        if found.key.split(':').next() == key.split(':').next() {
            (found.rows.clone(), found.memory_hits.clone())
        } else {
            (vec![], vec![])
        }
    }

    fn submit_file_search(&self, spec: FileJobSpec) {
        if !spec.mixed {
            self.cancel_files_timer();
        }
        let key = (spec.mixed, spec.index_ver, spec.text.clone(), spec.limit);
        if self.files_inflight.borrow().as_ref() == Some(&key) {
            return;
        }
        let epoch = self.files_gen.fetch_add(1, Ordering::AcqRel) + 1;
        *self.files_inflight.borrow_mut() = Some(key);
        let mut slot = self.files_worker.borrow_mut();
        if slot.is_none() {
            let (tx, rx) = std::sync::mpsc::channel::<FileJob>();
            let tx_msg = self.tx.clone();
            let latest = self.files_gen.clone();
            std::thread::spawn(move || {
                let mut ranker = matcher::Ranker::paths("");
                while let Ok(mut job) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        job = newer;
                    }
                    if job.epoch != latest.load(Ordering::Acquire) {
                        continue;
                    }
                    let empty = job.text.trim().is_empty();
                    let ranker_arg = if empty {
                        None
                    } else {
                        ranker.reparse(&job.text);
                        Some(&mut ranker)
                    };
                    let Some(order) = files::search_with(
                        &job.index,
                        ranker_arg,
                        &job.text,
                        job.now,
                        &job.work,
                        job.limit,
                        || job.epoch != latest.load(Ordering::Relaxed),
                    ) else {
                        continue;
                    };
                    if job.epoch != latest.load(Ordering::Acquire) {
                        continue;
                    }
                    let ctx = Ctx {
                        now: job.now,
                        config: &job.cfg,
                        workspace: job.workspace,
                        paste: job.cfg.clip.paste,
                    };
                    let rows = rows::files(&job.index, &order, &ctx);
                    if tx_msg
                        .send_blocking(Msg::FilesSearched {
                            epoch: job.epoch,
                            mixed: job.mixed,
                            index_ver: job.index_ver,
                            text: job.text,
                            limit: job.limit,
                            rows,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
            *slot = Some(tx);
        }
        if let Some(tx) = slot.as_ref()
            && tx
                .send(FileJob {
                    epoch,
                    mixed: spec.mixed,
                    index: spec.index,
                    index_ver: spec.index_ver,
                    text: spec.text,
                    now: spec.now,
                    work: spec.work,
                    limit: spec.limit,
                    cfg: spec.cfg,
                    workspace: spec.workspace,
                })
                .is_err()
        {
            *slot = None;
        }
    }

    fn search_files_later(self: &Rc<Self>, text: String) {
        if self.files_timer.borrow().is_some()
            && self.files_timer_query.borrow().as_deref() == Some(text.as_str())
        {
            return;
        }
        self.cancel_files_timer();
        *self.files_timer_query.borrow_mut() = Some(text.clone());
        let w = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(16), move || {
            let Some(d) = w.upgrade() else { return };
            d.files_timer.borrow_mut().take();
            d.files_timer_query.borrow_mut().take();
            if !d.drawer.is_open() || d.cur_mode.get() != Mode::All || *d.cur_query.borrow() != text
            {
                return;
            }
            let now = time::now();
            let cfg = d.cfg.borrow().clone();
            let workspace = d.here.borrow().workspace;
            let (index, index_ver, work) = {
                let data = d.data.borrow();
                let Some(index) = data.files.clone() else {
                    return;
                };
                let work = sources::work_roots(&data.repos, d.open.borrow().cwd.as_deref(), now);
                (index, data.files_ver, work)
            };
            {
                let m = d.mixed_files.borrow();
                if m.0 == index_ver && m.1 == text {
                    return;
                }
            }
            d.submit_file_search(FileJobSpec {
                mixed: true,
                index,
                index_ver,
                text,
                now,
                work,
                limit: MIXED_FILES,
                cfg,
                workspace,
            });
        });
        *self.files_timer.borrow_mut() = Some(id);
    }

    /// How the rows on show are drawn.
    fn view(&self) -> View {
        let o = self.open.borrow();
        if o.open_with.is_some() {
            return View::List;
        }
        match o.base {
            Mode::Power if o.acts_of.is_none() => self.cfg.borrow().screens.power.view,
            Mode::Yard if o.acts_of.is_none() => View::Tiles,
            _ => View::List,
        }
    }

    fn power<'a>(&self, d: &'a Data, cfg: &Config) -> power::Power<'a> {
        let recording =
            d.logbook
                .as_ref()
                .and_then(|lb| match (lb.meeting.is_some(), lb.screen.is_some()) {
                    (true, true) => Some("meeting and screen recordings are live"),
                    (true, false) => Some("a meeting recording is live"),
                    (false, true) => Some("a screen recording is live"),
                    (false, false) => None,
                });
        let update_running = roundhouse_update_active();
        power::Power {
            layover: d.layover.unwrap_or_else(|| {
                if cfg.lamps.layover && paths::have_program("layover") {
                    power::Layover::Asked
                } else {
                    power::Layover::Away
                }
            }),
            running: &d.running,
            recording,
            update_running,
            preflight: d.preflight.as_ref(),
        }
    }

    fn verbs<'a>(&self, d: &'a Data, cfg: &Config, now: f64) -> Verbs<'a> {
        let vpn = d.tablet.as_ref().and_then(|t| {
            let p = t
                .profiles
                .iter()
                .find(|p| p.default)
                .or(t.profiles.first())?;
            Some((p.name.as_str(), p.vpn()))
        });
        let have = |n: &str| paths::have_program(n);
        Verbs {
            next_event: lamps::next_event(&d.agenda, now),
            next_join: lamps::next_join(&d.agenda, now),
            player: d.tannoy.as_ref().and_then(Tannoy::player),
            vpn: if cfg.lamps.tablet { vpn } else { None },
            timetable: cfg.lamps.timetable && have("timetable"),
            telegraph: cfg.lamps.telegraph && have("telegraph"),
            switchyard: cfg.lamps.switchyard && have("yard"),
            lamproom: have("lamproom"),
            logbook: cfg.lamps.logbook && have("logbook"),
            logbook_status: d.logbook.as_ref(),
            paused: d
                .state
                .as_ref()
                .is_some_and(|s| s.recording == concourse_core::protocol::Recording::Paused),
        }
    }

    // ------------------------------------------------------------ drawing

    fn render(self: &Rc<Self>) {
        let (mut items, mode, parsed_text) = self.rows();
        let hidden = self.open.borrow().privacy.hidden;
        if hidden {
            for it in items.iter_mut().filter(|i| i.private) {
                let is_live = it.id.starts_with("live:");
                it.title = if is_live {
                    "A meeting (recording)".into()
                } else {
                    HIDDEN.into()
                };
                it.sub = if is_live {
                    "On air".into()
                } else {
                    rows::capitalize(it.source.tag())
                };
                let glyph = match (it.source, &it.icon) {
                    (Source::Clip, Icon::Image(_)) => "Im",
                    (Source::Clip, _) => "Tx",
                    (Source::Doc, _) => "Md",
                    (Source::Transcript, _) if is_live => "REC",
                    (Source::Transcript, _) => "Lb",
                    (Source::Memory, _) => "Mm",
                    _ => "··",
                };
                it.icon = Icon::Text(
                    std::borrow::Cow::Borrowed(glyph),
                    if is_live { Tone::Stop } else { Tone::Dim },
                );
                it.keys.clear();
                if let Some(sec) = &it.section {
                    it.section = Some(match it.source {
                        Source::Doc => {
                            if sec.to_lowercase().contains("redirect") {
                                "Related".into()
                            } else {
                                "Notes".into()
                            }
                        }
                        Source::Transcript if is_live => "Live now".into(),
                        Source::Transcript => "Recordings".into(),
                        Source::Memory => "Agent sessions".into(),
                        _ => "Private".into(),
                    });
                }
            }
        }
        self.follow(&items, mode, &parsed_text);
        let n = items.len();
        if self.selected.get() >= n {
            self.selected.set(n.saturating_sub(1));
        }
        // The mode chip.
        let base = self.open.borrow().base;
        let in_acts = self.open.borrow().acts_of.is_some();
        let ow_mime = self
            .open
            .borrow()
            .open_with
            .as_ref()
            .map(|ow| ow.mime.clone());
        let in_open_with = ow_mime.is_some();
        let alt_tab = self.open.borrow().alt_tab;
        self.cur_mode.set(mode);
        *self.cur_query.borrow_mut() = parsed_text;
        let chip = if in_open_with {
            Some("OPEN WITH".to_string())
        } else if in_acts {
            Some("ACTIONS".to_string())
        } else if mode != Mode::All && !(mode == Mode::Dmenu) {
            Some(mode.name().to_uppercase())
        } else {
            None
        };
        self.chip.set_visible(chip.is_some());
        self.chip.set_text(chip.as_deref().unwrap_or(""));
        for cls in ["go", "stop", "caution", "violet"] {
            self.chip.remove_css_class(cls);
        }
        match mode {
            Mode::Capture => self.chip.add_css_class("go"),
            Mode::Transcripts | Mode::MarkNote => self.chip.add_css_class("stop"),
            Mode::Memory => self.chip.add_css_class("violet"),
            _ => {}
        }
        let count_str = match n {
            0 => String::new(),
            1 => "1 item".to_string(),
            k => format!("{k} shown"),
        };
        let count_text = match ow_mime.as_deref() {
            Some(m) if !m.is_empty() && !count_str.is_empty() => format!("{m} · {count_str}"),
            Some(m) if !m.is_empty() => m.to_string(),
            _ => count_str,
        };
        self.count_label.set_text(&count_text);
        if !in_open_with
            && !in_acts
            && base != Mode::Dmenu
            && self.entry.placeholder_text().as_deref() != Some(mode.placeholder())
        {
            self.entry.set_placeholder_text(Some(mode.placeholder()));
        }
        let show_rail = !in_acts && !in_open_with && !alt_tab && mode != Mode::Dmenu;
        self.rail.set_visible(show_rail);
        if show_rail {
            self.render_rail(mode);
        }
        self.render_subbar(mode, in_acts || in_open_with || alt_tab);
        self.render_project_bar(mode, in_acts || in_open_with || alt_tab);
        // The share banner.
        let share = self
            .data
            .borrow()
            .state
            .as_ref()
            .map_or(Verdict::Clear, |s| s.share);
        let banner = match (hidden, share, mode) {
            (true, _, Mode::Capture | Mode::MarkNote) => Some(
                "Screen is shared: typed input bar text is visible; target file context and related items are locked",
            ),
            (true, Verdict::Sharing, _) => Some(
                "The screen is shared: clipboard, windows, notifications, notes, transcripts, and memory are blurred",
            ),
            (true, _, _) => Some(
                "Checking for a screen share: clipboard, windows, notifications, notes, transcripts, and memory are blurred",
            ),
            _ => None,
        };
        self.banner.set_visible(banner.is_some());
        self.banner.set_text(banner.unwrap_or(""));
        // The cards over the empty box.
        let empty_all = mode == Mode::All
            && !in_acts
            && !in_open_with
            && self.entry.text().trim().is_empty()
            && base == Mode::All;
        self.render_cards(empty_all);

        let tiled = self.view() == View::Tiles;
        self.fit(tiled && base == Mode::Yard);
        let show_preview = !tiled
            && !in_acts
            && !alt_tab
            && matches!(
                mode,
                Mode::All
                    | Mode::Clip
                    | Mode::Files
                    | Mode::Notes
                    | Mode::Capture
                    | Mode::Windows
                    | Mode::Symbols
                    | Mode::Notifs
                    | Mode::Transcripts
                    | Mode::MarkNote
                    | Mode::Memory
            );
        if !show_preview && self.preview.widget().get_visible() {
            self.preview.reset(false);
        }
        self.preview.widget().set_visible(show_preview);
        // Tiles need no box to type in: what is typed shows over them. The
        // Switchyard screen keeps it, with its chip, over the machines.
        self.top
            .set_visible(!tiled || self.open.borrow().base == Mode::Yard);
        if tiled {
            // Nor is anything on them private, so nothing is blurred.
            self.banner.set_visible(false);
            self.set_active_view(ActiveView::Tiles);
            self.render_tiles(items);
            return;
        }
        *self.tiles.borrow_mut() = None;

        let next_view = if !in_acts
            && !in_open_with
            && mode == Mode::Symbols
            && !self.shown_symbols.borrow().is_empty()
        {
            self.symbols_grid.borrow_mut().update(&items);
            ActiveView::Symbols
        } else if !in_acts && !in_open_with && mode == Mode::Apps && !items.is_empty() {
            self.apps_grid
                .borrow_mut()
                .update(&items, |ic, title| self.icon(ic, title));
            ActiveView::Apps
        } else {
            self.render_rows_pooled(&items, mode);
            ActiveView::Rows
        };
        self.set_active_view(next_view);
        self.ask_anew(&items);
        *self.shown.borrow_mut() = items;
        self.mark_selected();
        self.update_preview();
        self.footer_hints();
        // The key pressed while these were still being found.
        if !self.stale.get()
            && let Some(k) = self.waiting_key.take()
        {
            let w = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                if let Some(d) = w.upgrade()
                    && d.drawer.is_open()
                {
                    d.activate(k, false);
                }
            });
        }
    }

    /// Forgets a first press when what it asked about has changed: a job that
    /// started since was never shown.
    fn ask_anew(&self, next: &[Item]) {
        let armed = self.again.borrow().armed(Instant::now()).map(String::from);
        if let Some(armed) = armed
            && find_again_action(&self.shown.borrow(), &armed) != find_again_action(next, &armed)
        {
            self.again.borrow_mut().reset();
        }
    }

    /// Keeps the selection on its row when the list changes by itself (a new
    /// clip, a window that opened): on a list, once it was moved by hand, or
    /// where Enter acts on what is there, once the list has settled.
    fn follow(&self, items: &[Item], mode: Mode, text: &str) {
        let key = {
            let o = self.open.borrow();
            format!(
                "{mode:?}|{:?}|{}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{text}",
                o.base,
                o.acts_of.is_some(),
                o.open_with.is_some(),
                self.clip_filter.get(),
                self.sym_group.get(),
                self.app_letter.borrow(),
                self.note_folder.borrow(),
                self.logbook_filter.get(),
                self.memory_source.get(),
                self.memory_project.borrow(),
            )
        };
        if *self.rows_key.borrow() != key {
            *self.rows_key.borrow_mut() = key;
            self.rows_since.set(Instant::now());
            self.anchored.set(false);
            self.scroll_due.set(true);
            return;
        }
        let settled = matches!(mode, Mode::Clip | Mode::Windows | Mode::Notifs)
            && self.rows_since.get().elapsed() >= SETTLED;
        if !(self.anchored.get() || settled) || self.view() == View::Tiles {
            return;
        }
        let shown = self.shown.borrow();
        let Some(was) = shown.get(self.selected.get()) else {
            return;
        };
        if let Some(i) = row_now(items, was) {
            self.selected.set(i);
        }
    }

    fn set_active_view(&self, view: ActiveView) {
        if self.active_view.replace(view) == view {
            return;
        }
        self.rows_box.set_visible(view == ActiveView::Rows);
        self.symbols_grid
            .borrow()
            .widget()
            .set_visible(view == ActiveView::Symbols);
        self.apps_grid
            .borrow()
            .widget()
            .set_visible(view == ActiveView::Apps);
        self.tiles_box.set_visible(view == ActiveView::Tiles);
    }

    fn ensure_row_slot(self: &Rc<Self>, idx: usize) {
        let mut slots = self.row_slots.borrow_mut();
        while slots.len() <= idx {
            let section_lbl = label("", &["section", "group"]);
            section_lbl.set_visible(false);

            let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row_box.add_css_class("row");
            row_box.add_css_class("item");

            let icon_wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            icon_wrap.add_css_class("icon");
            icon_wrap.set_valign(gtk::Align::Center);
            icon_wrap.set_size_request(46, 46);
            icon_wrap.set_hexpand(false);
            icon_wrap.set_halign(gtk::Align::Start);
            row_box.append(&icon_wrap);

            let text_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
            text_box.set_hexpand(true);
            text_box.set_valign(gtk::Align::Center);
            let title_lbl = label("", &["name"]);
            title_lbl.set_ellipsize(pango::EllipsizeMode::End);
            text_box.append(&title_lbl);
            let sub_lbl = label("", &["sub"]);
            sub_lbl.set_ellipsize(pango::EllipsizeMode::End);
            sub_lbl.set_visible(false);
            text_box.append(&sub_lbl);
            row_box.append(&text_box);

            let keys_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            keys_box.set_valign(gtk::Align::Center);
            keys_box.set_visible(false);
            row_box.append(&keys_box);

            let lamp_lbl = label("●", &["lamp"]);
            lamp_lbl.set_valign(gtk::Align::Center);
            lamp_lbl.set_visible(false);
            row_box.append(&lamp_lbl);

            let right_lbl = label("", &[]);
            right_lbl.set_valign(gtk::Align::Center);
            right_lbl.set_visible(false);
            row_box.append(&right_lbl);

            let click_idx = Rc::new(Cell::new(slots.len()));
            let click = gtk::GestureClick::new();
            let w = Rc::downgrade(self);
            let ci = click_idx.clone();
            click.connect_released(move |g, presses, _, _| {
                if let Some(d) = w.upgrade() {
                    let ctrl = g
                        .current_event_state()
                        .contains(gdk::ModifierType::CONTROL_MASK);
                    d.click(
                        ci.get(),
                        if ctrl { Key::CtrlEnter } else { Key::Enter },
                        presses,
                    );
                }
            });
            row_box.add_controller(click);

            self.rows_box.append(&section_lbl);
            self.rows_box.append(&row_box);
            slots.push(RowSlot {
                section_lbl,
                row_box,
                icon_wrap,
                text_box,
                title_lbl,
                sub_lbl,
                keys_box,
                lamp_lbl,
                right_lbl,
                click_idx,
                last_section: None,
                last_icon: None,
                last_icon_title: String::new(),
                last_icon_pending: false,
                last_title: String::new(),
                last_sub: String::new(),
                last_keys: Vec::new(),
                last_lamp: None,
                last_right_text: String::new(),
                last_right_classes: &[],
                last_veiled: false,
            });
        }
    }

    fn render_rows_pooled(self: &Rc<Self>, items: &[Item], mode: Mode) {
        if items.is_empty() {
            let mut slots = self.row_slots.borrow_mut();
            for s in slots.iter_mut() {
                s.section_lbl.set_visible(false);
                s.row_box.set_visible(false);
                s.row_box.remove_css_class("selected");
                s.last_section = None;
                if !s.last_title.is_empty() {
                    s.title_lbl.set_text("");
                    s.title_lbl.set_attributes(None);
                    s.last_title.clear();
                }
                if !s.last_sub.is_empty() {
                    s.sub_lbl.set_text("");
                    s.last_sub.clear();
                }
                s.sub_lbl.set_visible(false);
                if !s.last_right_text.is_empty() {
                    s.right_lbl.set_text("");
                    s.last_right_text.clear();
                }
                s.right_lbl.set_visible(false);
            }
            let msg = if mode == Mode::All && self.entry.text().is_empty() {
                "Type to search apps, binds, tasks, notes and files. ; notes  ++ capture  ? logbook  ?? memory  : clip  / files"
            } else {
                "Nothing matches"
            };
            self.empty_lbl.set_text(msg);
            self.empty_lbl.set_visible(true);
            return;
        }
        self.empty_lbl.set_visible(false);
        self.ensure_row_slot(items.len() - 1);

        let hidden = self.open.borrow().privacy.hidden;
        let q = self.cur_query.borrow().clone();
        let has_q = !q.is_empty();
        let (ar16, ag16, ab16) = if has_q {
            let (ar, ag, ab) = preview::accent_rgba(&self.list);
            (
                (ar.clamp(0.0, 1.0) * 65535.0).round() as u16,
                (ag.clamp(0.0, 1.0) * 65535.0).round() as u16,
                (ab.clamp(0.0, 1.0) * 65535.0).round() as u16,
            )
        } else {
            (0, 0, 0)
        };
        let mut hl = self.highlighter.borrow_mut();
        if has_q {
            hl.reparse(&q);
        }
        let mut idx_buf = self.hl_idx_buf.borrow_mut();
        let mut runs_buf = self.hl_runs_buf.borrow_mut();
        let mixed = {
            let o = self.open.borrow();
            mode == Mode::All && o.acts_of.is_none() && o.open_with.is_none()
        };

        let mut slots = self.row_slots.borrow_mut();
        let mut prev_section: Option<&str> = None;
        for (i, it) in items.iter().enumerate() {
            let slot = &mut slots[i];
            slot.click_idx.set(i);
            slot.row_box.set_visible(true);

            let want_sec = if it.section.as_deref() != prev_section {
                prev_section = it.section.as_deref();
                it.section.clone()
            } else {
                None
            };
            if slot.last_section != want_sec {
                if let Some(s) = &want_sec {
                    slot.section_lbl.set_text(&s.to_uppercase());
                    slot.section_lbl.set_visible(true);
                } else {
                    slot.section_lbl.set_visible(false);
                }
                slot.last_section = want_sec;
            }

            let icon_needs_refresh = slot.last_icon.as_ref() != Some(&it.icon)
                || (matches!(it.icon, Icon::Auto) && slot.last_icon_title != it.title)
                || matches!(&it.icon, Icon::Image(p) if slot.last_icon_pending && !self.thumb_pending.borrow().contains_key(p));
            if icon_needs_refresh {
                let pending = self.fill_icon_wrap(&slot.icon_wrap, &it.icon, &it.title);
                slot.last_icon = Some(it.icon.clone());
                slot.last_icon_title.clone_from(&it.title);
                slot.last_icon_pending = pending;
            }

            // Blurred text can be read back, so what is blurred is a decoy.
            let veiled = it.private && hidden;
            if slot.last_veiled != veiled {
                if veiled {
                    slot.text_box.add_css_class("veiled");
                } else {
                    slot.text_box.remove_css_class("veiled");
                }
                slot.last_veiled = veiled;
            }
            let (raw_title, raw_sub): (Cow<'_, str>, Cow<'_, str>) = if veiled {
                let (dt, ds) = concourse_core::share::decoy(i);
                (Cow::Borrowed(dt), Cow::Borrowed(ds))
            } else {
                (
                    Cow::Borrowed(it.title.as_str()),
                    Cow::Borrowed(it.sub.as_str()),
                )
            };
            let shown_title = concourse_core::text::one_line(&raw_title, 200);
            if slot.last_title != shown_title {
                slot.title_lbl.set_text(&shown_title);
                slot.last_title = shown_title.clone();
            }
            if !veiled && has_q {
                hl.indices(&shown_title, &mut idx_buf);
                if !idx_buf.is_empty() {
                    matcher::merge_runs_into(&idx_buf, &mut runs_buf);
                    let attrs = highlight_attrs(&shown_title, &runs_buf, ar16, ag16, ab16);
                    slot.title_lbl.set_attributes(Some(&attrs));
                } else {
                    slot.title_lbl.set_attributes(None);
                }
            } else {
                slot.title_lbl.set_attributes(None);
            }

            let has_mem_markers = !veiled && raw_sub.contains('\x01');
            if has_mem_markers {
                let (clean_sub, sub_runs) = strip_marker_runs(&raw_sub, 200);
                if slot.last_sub != clean_sub {
                    slot.sub_lbl.set_text(&clean_sub);
                    slot.last_sub.clear();
                    slot.last_sub.push_str(&clean_sub);
                }
                if !sub_runs.is_empty() {
                    let (mr, mg, mb) = preview::accent_rgba(&self.list);
                    let attrs = snippet_highlight_attrs(
                        &sub_runs,
                        (mr.clamp(0.0, 1.0) * 65535.0).round() as u16,
                        (mg.clamp(0.0, 1.0) * 65535.0).round() as u16,
                        (mb.clamp(0.0, 1.0) * 65535.0).round() as u16,
                    );
                    slot.sub_lbl.set_attributes(Some(&attrs));
                } else {
                    slot.sub_lbl.set_attributes(None);
                }
                slot.sub_lbl.set_visible(!clean_sub.is_empty());
            } else {
                slot.sub_lbl.set_attributes(None);
                let shown_sub = concourse_core::text::one_line_cow(&raw_sub, 200);
                if shown_sub.is_empty() {
                    slot.sub_lbl.set_visible(false);
                    if !slot.last_sub.is_empty() {
                        slot.sub_lbl.set_text("");
                        slot.last_sub.clear();
                    }
                } else {
                    if slot.last_sub != shown_sub.as_ref() {
                        slot.sub_lbl.set_text(&shown_sub);
                        slot.last_sub.clear();
                        slot.last_sub.push_str(&shown_sub);
                    }
                    slot.sub_lbl.set_visible(true);
                }
            }

            if slot.last_keys != it.keys {
                clear(&slot.keys_box);
                if it.keys.is_empty() {
                    slot.keys_box.set_visible(false);
                } else {
                    for k in &it.keys {
                        slot.keys_box.append(&key_badge(k));
                    }
                    slot.keys_box.set_visible(true);
                }
                slot.last_keys.clone_from(&it.keys);
            }

            if slot.last_lamp != it.lamp {
                if let Some(t) = it.lamp {
                    slot.lamp_lbl.set_css_classes(&["lamp", t.class()]);
                    slot.lamp_lbl.set_visible(true);
                } else {
                    slot.lamp_lbl.set_visible(false);
                }
                slot.last_lamp = it.lamp;
            }

            let (right_text, right_classes): (Cow<'_, str>, &'static [&'static str]) =
                if mixed && it.source != Source::Line {
                    let cls = match it.source.pill_tone() {
                        Tone::Go => &["tag", "go"][..],
                        Tone::Caution => &["tag", "caution"][..],
                        Tone::Frost => &["tag", "frost"][..],
                        Tone::Violet => &["tag", "violet"][..],
                        Tone::Stop => &["tag", "stop"][..],
                        Tone::Burn => &["tag", "burn"][..],
                        _ => &["tag"][..],
                    };
                    (Cow::Owned(it.source.tag().to_uppercase()), cls)
                } else if !veiled && !it.meta.is_empty() {
                    let cls = match it.meta_tone {
                        Some(Tone::Go) => &["meta", "go"][..],
                        Some(Tone::Caution) => &["meta", "caution"][..],
                        Some(Tone::Stop) => &["meta", "stop"][..],
                        Some(Tone::Frost) => &["meta", "frost"][..],
                        Some(Tone::Violet) => &["meta", "violet"][..],
                        Some(Tone::Burn) => &["meta", "burn"][..],
                        _ => &["meta"][..],
                    };
                    (Cow::Borrowed(it.meta.as_str()), cls)
                } else if veiled && it.id.starts_with("live:") && !it.meta.is_empty() {
                    (Cow::Borrowed(it.meta.as_str()), &["meta", "stop"][..])
                } else {
                    (Cow::Borrowed(""), &[])
                };
            if right_text.is_empty() {
                slot.right_lbl.set_visible(false);
                if !slot.last_right_text.is_empty() {
                    slot.right_lbl.set_text("");
                    slot.last_right_text.clear();
                }
            } else {
                if slot.last_right_text != right_text.as_ref() {
                    slot.right_lbl.set_text(&right_text);
                    slot.last_right_text.clear();
                    slot.last_right_text.push_str(&right_text);
                }
                if slot.last_right_classes != right_classes {
                    slot.right_lbl.set_css_classes(right_classes);
                    slot.last_right_classes = right_classes;
                }
                slot.right_lbl.set_visible(true);
            }
        }
        for s in slots.iter_mut().skip(items.len()) {
            let had_content = !s.last_title.is_empty()
                || s.row_box.get_visible()
                || s.section_lbl.get_visible()
                || s.last_section.is_some();
            s.section_lbl.set_visible(false);
            s.row_box.set_visible(false);
            if had_content {
                s.row_box.remove_css_class("selected");
                s.last_section = None;
                s.title_lbl.set_text("");
                s.title_lbl.set_attributes(None);
                s.last_title.clear();
                if !s.last_sub.is_empty() {
                    s.sub_lbl.set_text("");
                    s.last_sub.clear();
                }
                s.sub_lbl.set_visible(false);
                if !s.last_right_text.is_empty() {
                    s.right_lbl.set_text("");
                    s.last_right_text.clear();
                }
                s.right_lbl.set_visible(false);
            }
        }
    }

    fn render_rail(&self, active: Mode) {
        let active_tab = match active {
            Mode::Capture => Mode::Notes,
            Mode::MarkNote => Mode::Transcripts,
            m => m,
        };
        if self.rail_state.last_active.replace(Some(active_tab)) != Some(active_tab) {
            for (btn, &(m, _, _)) in self.rail_state.buttons.iter().zip(&RAIL_TABS) {
                if m == active_tab {
                    btn.add_css_class("active");
                } else {
                    btn.remove_css_class("active");
                }
            }
        }
        let yard_failed = self.data.borrow().yard.iter().any(YardTask::failed);
        if self.rail_state.last_yard_failed.replace(yard_failed) != yard_failed {
            self.rail_state.yard_dot.set_visible(yard_failed);
        }
        let lb_live = self
            .data
            .borrow()
            .logbook
            .as_ref()
            .is_some_and(|s| s.meeting.is_some() || s.screen.is_some());
        if self.rail_state.last_lb_live.replace(lb_live) != lb_live {
            self.rail_state.lb_dot.set_visible(lb_live);
        }
    }

    fn render_subbar(self: &Rc<Self>, mode: Mode, hide: bool) {
        if hide {
            let mut st = self.subbar_state.borrow_mut();
            if st.key != SubbarKey::Hidden {
                self.subbar.set_visible(false);
                st.key = SubbarKey::Hidden;
                st.active_idx = None;
            }
            return;
        }
        type SubbarAction = Box<dyn Fn(&Rc<Board>)>;
        type SubbarSpec = (String, &'static [&'static str], SubbarAction);
        let (key, active_idx, specs): (SubbarKey, Option<usize>, Vec<SubbarSpec>) = match mode {
            Mode::Clip => {
                let (n_all, n_img, n_lnk, n_pin) = self.clip_counts.get();
                let cur = self.clip_filter.get();
                let idx = match cur {
                    ClipFilter::All => 0,
                    ClipFilter::Images => 1,
                    ClipFilter::Links => 2,
                    ClipFilter::Pinned => 3,
                };
                let filters = [
                    (ClipFilter::All, format!("All ({n_all})")),
                    (ClipFilter::Images, format!("Images ({n_img})")),
                    (ClipFilter::Links, format!("Links ({n_lnk})")),
                    (ClipFilter::Pinned, format!("Pinned ({n_pin})")),
                ];
                let specs = filters
                    .into_iter()
                    .map(|(f, lbl)| {
                        let cb: SubbarAction = Box::new(move |d| {
                            d.clip_filter.set(f);
                            d.selected.set(0);
                            d.render();
                        });
                        (lbl, &["pill"][..], cb)
                    })
                    .collect();
                (
                    SubbarKey::Clip(n_all, n_img, n_lnk, n_pin),
                    Some(idx),
                    specs,
                )
            }
            Mode::Symbols => {
                let cur = self.sym_group.get();
                let idx = SymbolGroup::ALL.iter().position(|&g| g == cur);
                let specs = SymbolGroup::ALL
                    .iter()
                    .map(|&g| {
                        let cb: SubbarAction = Box::new(move |d| {
                            d.sym_group.set(g);
                            d.selected.set(0);
                            d.render();
                        });
                        (g.label().to_string(), &["pill"][..], cb)
                    })
                    .collect();
                (SubbarKey::Symbols, idx, specs)
            }
            Mode::Notes => {
                if self.open.borrow().privacy.hidden && self.cfg.borrow().notes.private {
                    self.subbar.set_visible(false);
                    self.subbar_state.borrow_mut().key = SubbarKey::Hidden;
                    return;
                }
                let (total, folders) = {
                    let d = self.data.borrow();
                    let t = d.docs.as_ref().map_or(0, |v| v.len());
                    let f: Vec<(String, usize)> = d.doc_folders.iter().take(6).cloned().collect();
                    (t, f)
                };
                let cur = self.note_folder.borrow().clone();
                let idx = match cur.as_deref() {
                    None => Some(0),
                    Some(name) => folders.iter().position(|(f, _)| f == name).map(|p| p + 1),
                };
                let mut specs: Vec<SubbarSpec> = Vec::with_capacity(1 + folders.len());
                specs.push((
                    format!("All ({total})"),
                    &["pill"],
                    Box::new(|d| {
                        *d.note_folder.borrow_mut() = None;
                        d.selected.set(0);
                        d.render();
                    }),
                ));
                for (folder, count) in &folders {
                    let fc = folder.clone();
                    specs.push((
                        format!("{folder} ({count})"),
                        &["pill"],
                        Box::new(move |d| {
                            *d.note_folder.borrow_mut() = Some(fc.clone());
                            d.selected.set(0);
                            d.render();
                        }),
                    ));
                }
                (SubbarKey::Notes(total, folders), idx, specs)
            }
            Mode::Transcripts => {
                let lb = self.data.borrow().logbook.clone();
                let cur = self.logbook_filter.get();
                let counts: Vec<usize> = LogbookFilter::ALL
                    .iter()
                    .map(|&f| {
                        lb.as_ref().map_or(0, |st| {
                            let live = usize::from(
                                st.meeting.is_some()
                                    && matches!(f, LogbookFilter::All | LogbookFilter::Live)
                                    || (f == LogbookFilter::Marks
                                        && st
                                            .meeting
                                            .as_ref()
                                            .is_some_and(|m| !m.marks.is_empty())),
                            );
                            live + st.recordings.iter().filter(|r| f.matches_rec(r)).count()
                        })
                    })
                    .collect();
                let idx = LogbookFilter::ALL.iter().position(|&f| f == cur);
                let specs = LogbookFilter::ALL
                    .iter()
                    .zip(&counts)
                    .map(|(&f, &count)| {
                        let cb: SubbarAction = Box::new(move |d| {
                            d.logbook_filter.set(f);
                            d.selected.set(0);
                            d.render();
                        });
                        (format!("{} ({count})", f.label()), &["pill"][..], cb)
                    })
                    .collect();
                (SubbarKey::Logbook(counts), idx, specs)
            }
            Mode::Memory => {
                let d = self.data.borrow();
                let (n_claude, n_ag, n_t3, n_sessions) = match &d.memory_stats {
                    Some(st) => {
                        let mut c = 0usize;
                        let mut a = 0usize;
                        let mut t = 0usize;
                        for (k, v) in &st.by_kind {
                            match k.as_str() {
                                "claude" | "claude-work" => c += v,
                                "antigravity" => a += v,
                                "t3" => t += v,
                                _ => {}
                            }
                        }
                        (c, a, t, st.sessions)
                    }
                    None => (0, 0, 0, 0),
                };
                let n_notes = d.docs.as_ref().map_or(0, |v| v.len());
                let n_lb = d.logbook.as_ref().map_or(0, |st| {
                    st.recordings.len() + usize::from(st.meeting.is_some())
                });
                drop(d);
                let n_all = n_sessions + n_notes + n_lb;
                let counts = [n_all, n_claude, n_ag, n_t3, n_notes, n_lb];
                let cur = self.memory_source.get();
                let idx = MemorySource::ALL.iter().position(|&s| s == cur);
                let specs = MemorySource::ALL
                    .iter()
                    .zip(counts)
                    .map(|(&s, count)| {
                        let cb: SubbarAction = Box::new(move |d| {
                            d.memory_source.set(s);
                            d.selected.set(0);
                            d.render();
                        });
                        (format!("{} ({count})", s.label()), &["pill"][..], cb)
                    })
                    .collect();
                let key_pairs: Vec<(String, usize)> = MemorySource::ALL
                    .iter()
                    .zip(counts)
                    .map(|(s, c)| (s.label().to_string(), c))
                    .collect();
                (
                    SubbarKey::Memory(usize::from(self.window_mode), key_pairs),
                    idx,
                    specs,
                )
            }
            Mode::Apps if self.entry.text().is_empty() => {
                let letters = self.data.borrow().app_letters.clone();
                let cur = self.app_letter.borrow().clone();
                let idx = match cur.as_deref() {
                    None => Some(0),
                    Some(l) => letters.iter().position(|x| x == l).map(|p| p + 1),
                };
                let mut specs: Vec<SubbarSpec> = Vec::with_capacity(1 + letters.len());
                specs.push((
                    "All".to_string(),
                    &["pill", "az"],
                    Box::new(|d| {
                        *d.app_letter.borrow_mut() = None;
                        d.selected.set(0);
                        d.render();
                    }),
                ));
                for l in &letters {
                    let lc = l.clone();
                    specs.push((
                        l.clone(),
                        &["pill", "az"],
                        Box::new(move |d| {
                            *d.app_letter.borrow_mut() = Some(lc.clone());
                            d.selected.set(0);
                            d.render();
                        }),
                    ));
                }
                (SubbarKey::Apps(letters), idx, specs)
            }
            _ => {
                let mut st = self.subbar_state.borrow_mut();
                if st.key != SubbarKey::Hidden {
                    self.subbar.set_visible(false);
                    st.key = SubbarKey::Hidden;
                    st.active_idx = None;
                }
                return;
            }
        };

        let mut st = self.subbar_state.borrow_mut();
        if st.key != key {
            clear(&self.subbar);
            st.buttons.clear();
            for (lbl, classes, cb) in specs {
                let b = gtk::Button::with_label(&lbl);
                b.set_focusable(false);
                b.set_focus_on_click(false);
                for &c in classes {
                    b.add_css_class(c);
                }
                let w = Rc::downgrade(self);
                b.connect_clicked(move |_| {
                    if let Some(d) = w.upgrade() {
                        cb(&d);
                    }
                });
                self.subbar.append(&b);
                st.buttons.push(b);
            }
            if mode == Mode::Memory && !self.window_mode {
                let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                spacer.set_hexpand(true);
                self.subbar.append(&spacer);
                let win_btn = gtk::Button::with_label("Open window");
                win_btn.set_focusable(false);
                win_btn.set_focus_on_click(false);
                win_btn.add_css_class("pill");
                win_btn.add_css_class("pbtn-window");
                let w = Rc::downgrade(self);
                win_btn.connect_clicked(move |_| {
                    if let Some(d) = w.upgrade() {
                        let query = d.cur_query.borrow().clone();
                        let it = Item::new("mem:open-window", Source::Memory, "Open Memory window");
                        d.run(&it, Action::OpenMemoryWindow { query });
                    }
                });
                self.subbar.append(&win_btn);
            }
            st.key = key;
            st.active_idx = None;
        }
        if st.active_idx != active_idx {
            for (i, btn) in st.buttons.iter().enumerate() {
                if active_idx == Some(i) {
                    btn.add_css_class("active");
                } else {
                    btn.remove_css_class("active");
                }
            }
            st.active_idx = active_idx;
        }
        self.subbar.set_visible(true);
    }

    fn render_project_bar(self: &Rc<Self>, mode: Mode, hide: bool) {
        if hide
            || mode != Mode::Memory
            || (self.open.borrow().privacy.hidden && self.cfg.borrow().memory.private)
        {
            self.project_bar.set_visible(false);
            return;
        }
        let max_projects = if self.window_mode { 12 } else { 6 };
        let projects: Vec<(String, usize)> = self
            .data
            .borrow()
            .memory_stats
            .as_ref()
            .map(|st| st.projects.iter().take(max_projects).cloned().collect())
            .unwrap_or_default();
        if projects.is_empty() {
            self.project_bar.set_visible(false);
            return;
        }
        let cur = self.memory_project.borrow().clone();
        let next_key: Vec<(String, usize, Option<String>)> = projects
            .iter()
            .map(|(p, c)| (p.clone(), *c, cur.clone()))
            .collect();
        if *self.project_bar_key.borrow() != next_key {
            clear(&self.project_bar);
            let all_btn = gtk::Button::with_label("All projects");
            all_btn.set_focusable(false);
            all_btn.set_focus_on_click(false);
            all_btn.add_css_class("pill");
            all_btn.add_css_class("az");
            if cur.is_none() {
                all_btn.add_css_class("active");
            }
            let w = Rc::downgrade(self);
            all_btn.connect_clicked(move |_| {
                if let Some(d) = w.upgrade() {
                    *d.memory_project.borrow_mut() = None;
                    d.selected.set(0);
                    d.render();
                }
            });
            self.project_bar.append(&all_btn);

            for (proj, count) in &projects {
                let b = gtk::Button::with_label(&format!("{proj} ({count})"));
                b.set_focusable(false);
                b.set_focus_on_click(false);
                b.add_css_class("pill");
                b.add_css_class("az");
                if cur.as_deref() == Some(proj.as_str()) {
                    b.add_css_class("active");
                }
                let pc = proj.clone();
                let w = Rc::downgrade(self);
                b.connect_clicked(move |_| {
                    if let Some(d) = w.upgrade() {
                        let same = d.memory_project.borrow().as_deref() == Some(pc.as_str());
                        *d.memory_project.borrow_mut() = if same { None } else { Some(pc.clone()) };
                        d.selected.set(0);
                        d.render();
                    }
                });
                self.project_bar.append(&b);
            }
            *self.project_bar_key.borrow_mut() = next_key;
        }
        self.project_bar.set_visible(true);
    }

    fn update_preview(self: &Rc<Self>) {
        if !self.preview.widget().get_visible() {
            return;
        }
        let mode = self.cur_mode.get();
        let shown = self.shown.borrow();
        let sel = self.selected.get();
        let item = shown.get(sel).cloned();
        drop(shown);
        let w = Rc::downgrade(self);
        let on_act = move |k: Key| {
            if let Some(d) = w.upgrade() {
                d.act_on_selected(k, false);
            }
        };
        if mode == Mode::Symbols {
            let syms = self.shown_symbols.borrow();
            if let (Some(sym), Some(it)) = (syms.get(sel), item.as_ref()) {
                self.symbol_inspector.borrow_mut().update(sym, it);
                self.preview.show_symbol_inspector();
                return;
            }
        }
        let data = self.data.borrow();
        let clip_entry = item
            .as_ref()
            .and_then(|it| it.id.strip_prefix("clip:"))
            .and_then(|h| {
                data.clip_cache
                    .as_ref()
                    .and_then(|c| c.entries.iter().find(|e| e.hash == h))
            });
        let clip_excerpt = clip_entry.and_then(|e| {
            data.clip_cache
                .as_ref()
                .and_then(|c| c.excerpts.get(&e.hash))
                .map(Arc::as_ref)
        });
        let yard_task = item
            .as_ref()
            .and_then(|it| it.id.strip_prefix("yard:"))
            .and_then(|id| data.yard.iter().find(|t| t.id == id));
        let repo = item
            .as_ref()
            .and_then(|it| it.id.strip_prefix("repo:"))
            .and_then(|p| data.repos.iter().find(|r| r.path.to_string_lossy() == p));
        let (repo_tasks, repo_failed, repo_cards) = match repo {
            Some(r) => {
                let dir = r.path.display().to_string();
                let rt = data
                    .yard
                    .iter()
                    .filter(|t| t.dir.as_deref() == Some(dir.as_str()))
                    .count();
                let rf = data
                    .yard
                    .iter()
                    .any(|t| t.dir.as_deref() == Some(dir.as_str()) && t.failed());
                let rc = data
                    .open_cards
                    .iter()
                    .filter(|c| c.project.as_deref() == Some(r.name.as_str()))
                    .count();
                (rt, rf, rc)
            }
            None => (0, false, 0),
        };
        let card = item
            .as_ref()
            .and_then(|it| it.id.strip_prefix("card:"))
            .and_then(|id| data.cards.iter().find(|c| c.uuid == id));
        let notif = item
            .as_ref()
            .and_then(|it| it.id.strip_prefix("notif:"))
            .and_then(|id| id.parse::<i64>().ok())
            .and_then(|id| {
                data.notifs
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .and_then(|v| v.iter().find(|n| n.id == id))
            });
        let doc_hit = if mode == Mode::Notes {
            self.shown_doc_hits.borrow().get(sel).cloned()
        } else if mode == Mode::Memory {
            item.as_ref().and_then(|it| {
                let raw = it.id.strip_prefix("doc:")?;
                let path_part = raw.split(':').next().unwrap_or(raw);
                let docs = data.docs.as_ref()?;
                self.shown_doc_hits
                    .borrow()
                    .iter()
                    .find(|h| {
                        docs.get(h.doc_idx)
                            .is_some_and(|d| d.path.to_string_lossy() == path_part)
                    })
                    .cloned()
            })
        } else {
            None
        };
        let memory_hits_guard = self.shown_memory_hits.borrow();
        let memory_hit = item
            .as_ref()
            .filter(|it| it.source == Source::Memory)
            .and_then(|it| memory_hits_guard.get(&it.id));
        let doc = item
            .as_ref()
            .filter(|it| it.source == Source::Doc)
            .and_then(|it| {
                it.id
                    .strip_prefix("doc:")
                    .or_else(|| it.id.strip_prefix("capture:rel:"))
            })
            .and_then(|id| {
                let path_part = id.split(':').next().unwrap_or(id);
                data.docs
                    .as_ref()
                    .and_then(|v| v.iter().find(|d| d.path.to_string_lossy() == path_part))
            });
        let doc_line = doc_hit.as_ref().and_then(|h| h.matched_line);
        let cur_query = self.cur_query.borrow().clone();
        let capture_plan = self.cur_capture.borrow().clone();
        let is_live_recording = item.as_ref().is_some_and(|it| it.id.starts_with("live:"));
        let recording = item
            .as_ref()
            .and_then(|it| {
                it.id.strip_prefix("rec:").or_else(|| {
                    it.id.strip_prefix("transcript:").and_then(|rest| {
                        let (p, _) = rest.rsplit_once(':')?;
                        PathBuf::from(p).parent().map(|_| p)
                    })
                })
            })
            .and_then(|p| {
                data.logbook.as_ref().and_then(|st| {
                    st.recordings
                        .iter()
                        .find(|r| r.path == p || r.transcript_path.as_deref() == Some(p))
                })
            });
        let recording_title = recording.map(|r| lamps::resolve_meeting_title(r, &data.agenda));
        let hidden = self.open.borrow().privacy.hidden;
        let ow_state = self.open.borrow().open_with.clone();
        let empty_home = mode == Mode::All
            && self.open.borrow().acts_of.is_none()
            && ow_state.is_none()
            && self.entry.text().trim().is_empty()
            && self.open.borrow().base == Mode::All;
        let open_with = ow_state.as_ref().map(|ow| OpenWithPreview {
            path: &ow.path,
            mime: &ow.mime,
            current_default: ow.current_default.as_deref(),
            private: ow.private,
        });
        let ctx = PreviewCtx {
            item: item.as_ref(),
            hidden,
            empty_home,
            now: time::now(),
            query: &cur_query,
            clip_entry,
            clip_excerpt,
            yard_task,
            yard_summary: data.summary.as_ref(),
            repo,
            repo_tasks,
            repo_failed,
            repo_cards,
            card,
            notif,
            doc,
            doc_line,
            memory_hit,
            capture_plan: capture_plan.as_ref(),
            logbook_status: data.logbook.as_ref(),
            recording,
            recording_title: recording_title.as_deref(),
            is_live_recording,
            workspace: self.here.borrow().workspace,
            open_with,
        };
        let w3 = Rc::downgrade(self);
        let on_redraw = move || {
            if let Some(d) = w3.upgrade() {
                d.update_preview();
            }
        };
        self.preview.show(ctx, on_act, on_redraw);
    }

    /// The Switchyard screen widens the box; the others keep the config's
    /// width.
    fn fit(&self, wide: bool) {
        let cfg_width = self.cfg.borrow().board.width;
        let (width, height) = if wide {
            (cfg_width.max(YARD_WIDTH), YARD_HEIGHT)
        } else {
            (cfg_width, LIST_HEIGHT)
        };
        if self.scroller.max_content_height() != height {
            self.scroller.set_max_content_height(height);
        }
        if self.width.get() != width {
            self.width.set(width);
            self.drawer.set_geometry(width, MAX_HEIGHT_SHARE, 8.0);
        }
    }

    fn render_tiles(self: &Rc<Self>, items: Vec<Item>) {
        let head = (self.open.borrow().base == Mode::Yard).then(|| self.yard_head.borrow().clone());
        let mut tiles_slot = self.tiles.borrow_mut();
        let shape = head
            .as_ref()
            .map(|(asides, places)| Head { asides, places });
        let updated_in_place = match tiles_slot.as_mut() {
            Some(tv) => tv.try_update(&items, shape),
            None => false,
        };
        if updated_in_place {
            self.ask_anew(&items);
        } else {
            if tiles_slot.is_some() {
                // Hold on to the tile that was selected, wherever it is now.
                let was = self
                    .shown
                    .borrow()
                    .get(self.selected.get())
                    .map(|it| it.id.clone());
                let at = items.iter().position(|it| Some(&it.id) == was.as_ref());
                self.selected.set(at.unwrap_or(0));
                // What a second press was asked about has changed: ask anew.
                self.again.borrow_mut().reset();
            }
            clear(&self.tiles_box);
            let w = Rc::downgrade(self);
            let shape = head
                .as_ref()
                .map(|(asides, places)| Head { asides, places });
            let view = TileView::new(&items, &self.tiles_box, shape, move |i, presses| {
                if let Some(d) = w.upgrade() {
                    d.click(i, Key::Enter, presses);
                }
            });
            *tiles_slot = Some(view);
            if self
                .prev_selected
                .get()
                .is_some_and(|(v, _)| v == ActiveView::Tiles)
            {
                self.prev_selected.set(None);
            }
        }
        drop(tiles_slot);
        *self.shown.borrow_mut() = items;
        *self.built_head.borrow_mut() = head;

        let order = matcher::rank(&self.shown.borrow(), &self.entry.text(), |_| 0.0);
        let mut off = vec![true; self.shown.borrow().len()];
        for i in &order {
            off[*i] = false;
        }
        let typed = self.typed.replace(false) && !self.entry.text().is_empty();
        if let Some(best) = order.first()
            && (typed || off.get(self.selected.get()).copied().unwrap_or(true))
        {
            self.selected.set(*best);
        }
        *self.off.borrow_mut() = off;
        self.mark_selected();
        self.say_tiles();
        self.footer_hints();
    }

    /// The words around the tiles, and the tile that waits for its second
    /// press.
    fn say_tiles(&self) {
        let tiles = self.tiles.borrow();
        let Some(tiles) = tiles.as_ref() else {
            return;
        };
        let shown = self.shown.borrow();
        let waiting = self
            .again
            .borrow()
            .armed(Instant::now())
            .map(String::from)
            .and_then(|what| {
                shown.iter().enumerate().find_map(|(i, it)| {
                    it.acts.iter().find_map(|a| match &a.action {
                        Action::Again { warn, .. } if press_id(it, &a.label) == what => {
                            Some((i, warn.clone(), what.clone()))
                        }
                        _ => None,
                    })
                })
            });
        // What came up at the second press is said in place of the row's own.
        let waiting = waiting.map(|(i, warn, what)| match &self.open.borrow().leave_asks {
            Some((w, ask, _)) if *w == what => (i, ask.clone()),
            _ => (i, warn),
        });
        let yard_screen = self.open.borrow().base == Mode::Yard;
        let d = self.data.borrow();
        let (note, note_tone) = match &waiting {
            Some((_, warn)) => (warn.clone(), Tone::Stop),
            None if yard_screen && d.yard_quiet => (
                match d.yard_heard {
                    Some(at) => format!(
                        "Switchyard did not answer · last heard {}",
                        time::ago(at, time::now())
                    ),
                    None => "Switchyard did not answer".into(),
                },
                Tone::Stop,
            ),
            None if yard_screen => yard::note(&d.yard),
            None => match power::blocked(&self.power(&d, &self.cfg.borrow())) {
                Some(busy) => (busy, Tone::Caution),
                None => ("asks twice".to_string(), Tone::Dim),
            },
        };
        tiles.say(&Said {
            typed: &self.entry.text(),
            note: &note,
            note_tone,
            off: &self.off.borrow(),
            armed: waiting.map(|(i, _)| i),
        });
    }

    fn render_cards(self: &Rc<Self>, show: bool) {
        if !show {
            self.cards.set_visible(false);
            return;
        }
        let now = time::now();
        let d = self.data.borrow();
        let hidden = self.open.borrow().privacy.hidden;
        let mut tiles: Vec<(String, String, String, &'static str)> = vec![];
        if let Some(e) = lamps::next_event(&d.agenda, now).filter(|e| e.start - now < 4.0 * 3600.0)
        {
            let when = if e.start <= now {
                "now".to_string()
            } else {
                time::until(e.start, now)
            };
            let title = if hidden {
                "A meeting".to_string()
            } else {
                e.title.clone()
            };
            let key = if e.link.is_some() {
                "F1 joins"
            } else {
                "F1 opens"
            };
            tiles.push((
                "TIMETABLE".into(),
                title,
                format!("{when} · {key}"),
                "violet",
            ));
        }
        let failed: Vec<&YardTask> = d.yard.iter().filter(|t| t.failed()).collect();
        if !failed.is_empty() {
            let names: Vec<&str> = failed
                .iter()
                .take(2)
                .map(|t| {
                    if t.label.is_empty() {
                        t.id.as_str()
                    } else {
                        t.label.as_str()
                    }
                })
                .collect();
            tiles.push((
                "SWITCHYARD".into(),
                format!("{} failed", failed.len()),
                format!("{} · F2 board", names.join(", ")),
                "stop",
            ));
        } else if !d.running.is_empty() {
            tiles.push((
                "SWITCHYARD".into(),
                format!("{} running", d.running.len()),
                "F2 board".into(),
                "frost",
            ));
        }
        if let Some(m) = d.logbook.as_ref().and_then(|s| s.meeting.as_ref()) {
            let elapsed = time::clock_hms((now - m.started).max(0.0));
            let title = if hidden {
                "A meeting".to_string()
            } else {
                m.title
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("On air · meeting")
                    .to_string()
            };
            tiles.push((
                "LOGBOOK".into(),
                title,
                format!("{elapsed} · F4 opens"),
                "stop",
            ));
        }
        if let Some(p) = d.tannoy.as_ref().and_then(Tannoy::player) {
            let t = if hidden || d.tannoy.as_ref().is_some_and(|t| t.hidden) {
                p.name.clone()
            } else {
                p.track.title.clone()
            };
            let verb = if p.status == "playing" {
                "F3 pauses"
            } else {
                "F3 plays"
            };
            tiles.push((
                "TANNOY".into(),
                t,
                format!("{} · {verb}", p.name),
                if p.status == "playing" { "go" } else { "dim" },
            ));
        }
        drop(d);
        if *self.last_cards.borrow() == tiles {
            self.cards.set_visible(!tiles.is_empty());
            return;
        }
        clear(&self.cards);
        let mut heads = Vec::with_capacity(tiles.len());
        for (i, (head, title, sub, tone)) in tiles.iter().enumerate() {
            let tile = gtk::Box::new(gtk::Orientation::Vertical, 2);
            tile.add_css_class("tile");
            tile.add_css_class(tone);
            tile.append(&label(head, &["section"]));
            let t = label(title, &["name"]);
            t.set_ellipsize(gtk::pango::EllipsizeMode::End);
            tile.append(&t);
            let s = label(sub, &["sub"]);
            s.set_ellipsize(gtk::pango::EllipsizeMode::End);
            tile.append(&s);
            let click = gtk::GestureClick::new();
            let w = Rc::downgrade(self);
            let which = head.clone();
            click.connect_released(move |_, _, _, _| {
                if let Some(d) = w.upgrade() {
                    d.card(&which);
                }
            });
            tile.add_controller(click);
            tile.set_tooltip_text(Some(&format!("F{}", i + 1)));
            self.cards.append(&tile);
            heads.push(head.clone());
        }
        *self.card_heads.borrow_mut() = heads;
        let nonempty = !tiles.is_empty();
        *self.last_cards.borrow_mut() = tiles;
        self.cards.set_visible(nonempty);
    }

    fn card(self: &Rc<Self>, which: &str) {
        if self.open.borrow().busy {
            return;
        }
        let prog = |n: &str| paths::program(n).display().to_string();
        let action = match which {
            "TIMETABLE" => {
                let d = self.data.borrow();
                let event = lamps::next_event(&d.agenda, time::now());
                let mut argv = vec![prog("timetable")];
                if event.is_some_and(|e| e.link.is_some()) {
                    argv.push("join".into());
                    if let Some(key) = event.and_then(lamps::Event::join_key) {
                        argv.extend(["--key".into(), key]);
                    }
                    Action::Run { argv, dir: None }
                } else {
                    argv.extend(["show".into(), "--center".into()]);
                    Action::Spawn { argv, dir: None }
                }
            }
            "SWITCHYARD" => Action::spawn(&[prog("yard"), "show".into(), "--center".into()]),
            "TANNOY" => Action::spawn(&[prog("tannoy"), "play-pause".into()]),
            "LOGBOOK" => Action::Mode(Mode::Transcripts),
            _ => return,
        };
        let it = Item::new(format!("card:{which}"), Source::Verb, which);
        self.run(&it, action);
    }

    fn function_key(self: &Rc<Self>, n: usize) {
        // F1 is the meeting, F2 Switchyard, F3 Tannoy and F4 Logbook.
        let want = ["TIMETABLE", "SWITCHYARD", "TANNOY", "LOGBOOK"][n];
        if self.cards.get_visible() && self.card_heads.borrow().iter().any(|h| h == want) {
            self.card(want);
        }
    }

    fn has_theme_icon(&self, name: &str) -> bool {
        if let Some(&has) = self.icon_has_cache.borrow().get(name) {
            return has;
        }
        let theme = gtk::IconTheme::for_display(&WidgetExt::display(self.drawer.window()));
        let has = theme.has_icon(name);
        self.icon_has_cache
            .borrow_mut()
            .insert(name.to_string(), has);
        has
    }

    /// Fills `wrap` with `icon`. Returns `true` if an async thumbnail is still pending.
    fn fill_icon_wrap(&self, wrap: &gtk::Box, icon: &Icon, title: &str) -> bool {
        clear(wrap);
        wrap.remove_css_class("plain");
        wrap.remove_css_class("big");
        let text = |t: &str, tone: Tone| {
            let l = label(t, &["glyph", tone.class()]);
            l.set_xalign(0.5);
            l.set_yalign(0.5);
            l.set_justify(gtk::Justification::Center);
            l.upcast::<gtk::Widget>()
        };
        let mut pending_thumb = false;
        let child: gtk::Widget = match icon {
            Icon::Auto => {
                wrap.add_css_class("plain");
                let t = concourse_core::item::initials(title);
                if t.chars().count() <= 2 && t.chars().any(|c| c as u32 > 0x2000) {
                    wrap.add_css_class("big");
                }
                text(&t, Tone::Fg)
            }
            Icon::Named(name) if name.starts_with('/') => {
                let img = gtk::Image::from_file(name);
                img.set_pixel_size(36);
                img.upcast()
            }
            Icon::Named(name) => {
                if self.has_theme_icon(name) {
                    let img = gtk::Image::from_icon_name(name);
                    img.set_pixel_size(36);
                    img.upcast()
                } else {
                    wrap.add_css_class("plain");
                    text(&concourse_core::item::initials(name), Tone::Fg)
                }
            }
            Icon::Text(t, tone) => {
                wrap.add_css_class("plain");
                if t.chars().count() <= 2 && t.chars().any(|c| c as u32 > 0x2000) {
                    wrap.add_css_class("big");
                }
                text(t, *tone)
            }
            Icon::Drawn(art, tone) => {
                wrap.add_css_class("plain");
                drawing(*art, *tone, 26).upcast()
            }
            Icon::Image(path) => match self.thumbs.borrow_mut().get(path) {
                Some(Some(tex)) => {
                    let p = gtk::Picture::for_paintable(&tex);
                    p.set_content_fit(gtk::ContentFit::Cover);
                    p.set_can_shrink(true);
                    p.set_size_request(46, 46);
                    p.upcast()
                }
                Some(None) => {
                    wrap.add_css_class("plain");
                    text("Im", Tone::Dim)
                }
                None => {
                    pending_thumb = true;
                    let p = gtk::Picture::new();
                    p.set_content_fit(gtk::ContentFit::Cover);
                    p.set_can_shrink(true);
                    p.set_size_request(46, 46);
                    let mut pending = self.thumb_pending.borrow_mut();
                    let entry = pending.entry(path.clone()).or_default();
                    entry.retain(|w| w.upgrade().is_some());
                    let first = entry.is_empty();
                    entry.push(p.downgrade());
                    drop(pending);
                    if first
                        && let Some(evicted) = self.thumb_loader.request(
                            path.clone(),
                            96,
                            96,
                            self.thumb_gen.get(),
                            false,
                        )
                        && evicted != *path
                    {
                        self.thumb_pending.borrow_mut().remove(&evicted);
                    }
                    p.upcast()
                }
            },
            Icon::Swatch(r, g, b) => preview::color_swatch(*r, *g, *b, 46, 46, 10.0).upcast(),
        };
        child.set_hexpand(true);
        child.set_vexpand(true);
        child.set_halign(gtk::Align::Center);
        child.set_valign(gtk::Align::Center);
        wrap.append(&child);
        pending_thumb
    }

    fn icon(&self, icon: &Icon, title: &str) -> gtk::Widget {
        let wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        wrap.add_css_class("icon");
        wrap.set_valign(gtk::Align::Center);
        wrap.set_size_request(46, 46);
        wrap.set_hexpand(false);
        wrap.set_halign(gtk::Align::Start);
        self.fill_icon_wrap(&wrap, icon, title);
        wrap.upcast()
    }

    fn apply_thumb(self: &Rc<Self>, epoch: u64, path: PathBuf, img: Option<DecodedThumb>) {
        if epoch != self.thumb_gen.get() {
            return;
        }
        let tex = img.map(preview::to_texture);
        self.thumbs.borrow_mut().insert(path.clone(), tex.clone());
        let Some(waiters) = self.thumb_pending.borrow_mut().remove(&path) else {
            return;
        };
        if let Some(tex) = tex {
            for w in waiters {
                if let Some(pic) = w.upgrade() {
                    pic.set_paintable(Some(&tex));
                }
            }
        } else if waiters.iter().any(|w| w.upgrade().is_some()) && self.drawer.is_open() {
            self.schedule_render();
        }
    }

    fn widget_slot_raw(&self, view: ActiveView, idx: usize) -> Option<gtk::Box> {
        match view {
            ActiveView::Rows => self.row_slots.borrow().get(idx).map(|s| s.row_box.clone()),
            ActiveView::Symbols => self.symbols_grid.borrow().raw_tile(idx),
            ActiveView::Apps => self.apps_grid.borrow().raw_tile(idx),
            ActiveView::Tiles => self
                .tiles
                .borrow()
                .as_ref()
                .and_then(|tv| tv.tiles.get(idx).cloned()),
        }
    }

    fn widget_for(&self, view: ActiveView, idx: usize) -> Option<gtk::Box> {
        match view {
            ActiveView::Rows => (idx < self.shown.borrow().len())
                .then(|| self.row_slots.borrow().get(idx).map(|s| s.row_box.clone()))
                .flatten(),
            ActiveView::Symbols => self.symbols_grid.borrow().tile(idx),
            ActiveView::Apps => self.apps_grid.borrow().tile(idx),
            ActiveView::Tiles => self
                .tiles
                .borrow()
                .as_ref()
                .and_then(|tv| tv.tiles.get(idx).cloned()),
        }
    }

    fn mark_selected(self: &Rc<Self>) {
        let view = self.active_view.get();
        let sel = self.selected.get();
        let prev = self.prev_selected.replace(Some((view, sel)));
        if let Some((pv, pi)) = prev
            && (pv != view || pi != sel)
            && let Some(old) = self.widget_slot_raw(pv, pi)
        {
            old.remove_css_class("selected");
        }
        // The same row redrawn stays where the wheel left it.
        let moved = self.scroll_due.take() || prev != Some((view, sel));
        if let Some(new) = self.widget_for(view, sel) {
            new.add_css_class("selected");
            if moved && !self.scroll_queued.replace(true) {
                let w = Rc::downgrade(self);
                glib::idle_add_local_once(move || {
                    let Some(d) = w.upgrade() else { return };
                    d.scroll_queued.set(false);
                    let cur_view = d.active_view.get();
                    let cur_sel = d.selected.get();
                    if let Some(target) = d.widget_for(cur_view, cur_sel)
                        && let Some(b) = target.compute_bounds(&d.list)
                    {
                        let adj = d.scroller.vadjustment();
                        let pad = 6.0;
                        let top = (b.y() as f64 - pad).max(0.0);
                        let bottom = (b.y() + b.height()) as f64 + pad;
                        if top < adj.value() {
                            adj.set_value(top);
                        } else if bottom > adj.value() + adj.page_size() && adj.page_size() > 0.0 {
                            adj.set_value((bottom - adj.page_size()).max(0.0));
                        }
                    }
                });
            }
        }
    }

    fn footer_hints(&self) {
        if self.open.borrow().busy {
            self.footer.set_text("Running…");
            return;
        }
        let shown = self.shown.borrow();
        let next = self.tab_to(false).map(|m| match m {
            Mode::All => "search".to_string(),
            m => m.name().to_string(),
        });
        let tiled = self.view() == View::Tiles;
        let in_acts = self.open.borrow().acts_of.is_some();
        let in_open_with = self.open.borrow().open_with.is_some();
        let esc_label = if in_acts || in_open_with {
            "back"
        } else if tiled && !self.entry.text().is_empty() {
            "clear"
        } else {
            "close"
        };
        let Some(it) = shown.get(self.selected.get()) else {
            let mut right = vec![];
            if let Some(n) = next {
                right.push(("Tab".to_string(), n));
            }
            right.push(("Esc".to_string(), esc_label.to_string()));
            self.footer.set_hints(&[], &right);
            return;
        };
        if tiled && self.off.borrow().get(self.selected.get()) == Some(&true) {
            self.footer.set_hints(
                &[("Nothing matches".to_string(), String::new())],
                &[("Esc".to_string(), "clear".to_string())],
            );
            return;
        }
        let left: Vec<(String, String)> = it
            .acts
            .iter()
            .filter(|a| !a.label.is_empty())
            .take(4)
            .map(|a| (a.key.label().into_owned(), a.label.as_ref().to_owned()))
            .collect();
        let mut right: Vec<(String, String)> = vec![];
        if !in_acts && !in_open_with && it.source == Source::File && it.id.starts_with("file:") {
            right.push(("Alt ⏎".to_string(), "open with".to_string()));
        } else if it.acts.len() > 1 && !in_acts && !in_open_with {
            right.push(("Alt ⏎".to_string(), "actions".to_string()));
        }
        if let Some(n) = next {
            right.push(("Tab".to_string(), n));
        }
        right.push(("Esc".to_string(), esc_label.to_string()));
        self.footer.set_hints(&left, &right);
    }

    // ------------------------------------------------------------ keys

    fn step(self: &Rc<Self>, by: i64, wrap: bool) {
        let n = self.shown.borrow().len() as i64;
        if n == 0 {
            return;
        }
        let mut s = self.selected.get() as i64 + by;
        s = if wrap {
            s.rem_euclid(n)
        } else {
            s.clamp(0, n - 1)
        };
        let next = s as usize;
        if next == self.selected.get() {
            return;
        }
        self.select(next);
    }

    /// Up or Down on a grid. The first and last rows have nothing past them.
    fn step_row(self: &Rc<Self>, cols: usize, down: bool) {
        let (at, last) = (
            self.selected.get(),
            self.shown.borrow().len().saturating_sub(1),
        );
        let to = if !down {
            at.checked_sub(cols)
        } else {
            (at / cols < last / cols).then(|| (at + cols).min(last))
        };
        if let Some(to) = to {
            self.select(to);
        }
    }

    fn select(self: &Rc<Self>, i: usize) {
        self.selected.set(i);
        self.anchored.set(true);
        self.waiting_key.set(None);
        self.again.borrow_mut().reset();
        self.mark_selected();
        self.say_tiles();
        self.update_preview();
        self.footer_hints();
    }

    /// An arrow key on the tiles. It starts from all of them again.
    fn step_tiles(self: &Rc<Self>, dir: Dir) {
        if !self.entry.text().is_empty() {
            self.entry.set_text("");
        }
        let to = match &*self.tiles.borrow() {
            Some(t) => tiles::step(&t.rows, self.selected.get(), dir),
            None => return,
        };
        self.select(to);
    }

    /// The keys that differ on tiles: the arrows go four ways, and letters
    /// come here because there is no box to type in.
    fn key_on_tiles(self: &Rc<Self>, key: gdk::Key) -> bool {
        use gdk::Key as K;
        let text = self.entry.text().to_string();
        match key {
            K::Left | K::KP_Left => self.step_tiles(Dir::Left),
            K::Right | K::KP_Right => self.step_tiles(Dir::Right),
            K::Up | K::KP_Up => self.step_tiles(Dir::Up),
            K::Down | K::KP_Down => self.step_tiles(Dir::Down),
            K::Escape | K::BackSpace if text.is_empty() => return false,
            K::Escape => self.entry.set_text(""),
            K::BackSpace => {
                let mut t = text;
                t.pop();
                self.entry.set_text(&t);
            }
            _ => match key.to_unicode() {
                Some(c) if !c.is_control() && !(c == ' ' && text.is_empty()) => {
                    self.entry.set_text(&format!("{text}{c}"));
                }
                _ => return false,
            },
        }
        true
    }

    /// Whether `key` would write in the search box, were the focus there.
    fn types(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let chord = gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK;
        // A dead key or Compose starts a letter.
        let starts = |n: &str| n.starts_with("dead_") || n == "Multi_key";
        let writes = key == gdk::Key::BackSpace
            || key.to_unicode().is_some_and(|c| !c.is_control())
            || key.name().is_some_and(|n| starts(&n));
        writes
            && !mods.intersects(chord)
            && self.view() == View::List
            && !gtk::prelude::GtkWindowExt::focus(self.drawer.window())
                .is_some_and(|f| f.is_ancestor(&self.entry) || f == self.entry)
    }

    fn key(self: &Rc<Self>, key: gdk::Key, mods: gdk::ModifierType) -> glib::Propagation {
        use gdk::Key as K;
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
        let alt = mods.contains(gdk::ModifierType::ALT_MASK);
        let stop = glib::Propagation::Stop;
        // On the Switchyard screen with nothing typed, 1 to 9 run the task
        // with that number key.
        if self.view() == View::Tiles
            && self.open.borrow().base == Mode::Yard
            && !ctrl
            && !alt
            && self.entry.text().is_empty()
            && let Some(c) = key.to_unicode().filter(|c| ('1'..='9').contains(c))
        {
            let at = self
                .shown
                .borrow()
                .iter()
                .position(|it| it.keys.first().is_some_and(|k| *k == c.to_string()));
            if let Some(i) = at {
                self.select(i);
                self.activate(Key::Enter, false);
            }
            return stop;
        }
        if self.view() == View::Tiles && !ctrl && !alt && self.key_on_tiles(key) {
            return stop;
        }
        let grid_cols =
            if self.open.borrow().acts_of.is_none() && self.open.borrow().open_with.is_none() {
                match self.cur_mode.get() {
                    Mode::Symbols => Some(grid::SYM_COLS as i64),
                    Mode::Apps => Some(grid::APP_COLS as i64),
                    _ => None,
                }
            } else {
                None
            };
        match key {
            K::Escape => {
                if self.open.borrow().open_with.is_some() {
                    self.leave_open_with();
                } else if self.open.borrow().acts_of.is_some() {
                    self.leave_acts();
                } else {
                    self.drawer.close(Close::Escape);
                }
                stop
            }
            K::Down | K::KP_Down => {
                match grid_cols {
                    Some(cols) => self.step_row(cols as usize, true),
                    None => self.step(1, false),
                }
                stop
            }
            K::Up | K::KP_Up => {
                match grid_cols {
                    Some(cols) => self.step_row(cols as usize, false),
                    None => self.step(-1, false),
                }
                stop
            }
            K::Right | K::KP_Right if grid_cols.is_some() && self.entry.text().is_empty() => {
                self.step(1, false);
                stop
            }
            K::Left | K::KP_Left if grid_cols.is_some() && self.entry.text().is_empty() => {
                self.step(-1, false);
                stop
            }
            K::Page_Down | K::KP_Page_Down => {
                self.step(8, false);
                stop
            }
            K::Page_Up | K::KP_Page_Up => {
                self.step(-8, false);
                stop
            }
            K::Tab | K::ISO_Left_Tab if !self.open.borrow().alt_tab => {
                if let Some(m) = self.tab_to(shift || key == K::ISO_Left_Tab) {
                    self.enter(m);
                }
                stop
            }
            K::Tab | K::ISO_Left_Tab => {
                self.step(
                    if shift || key == K::ISO_Left_Tab {
                        -1
                    } else {
                        1
                    },
                    true,
                );
                stop
            }
            K::Return | K::KP_Enter | K::ISO_Enter => {
                let repeat = self.enter_down.replace(true);
                let k = if ctrl {
                    Key::CtrlEnter
                } else if shift {
                    Key::ShiftEnter
                } else if alt {
                    if !repeat {
                        self.toggle_acts();
                    }
                    return stop;
                } else {
                    Key::Enter
                };
                self.activate(k, repeat);
                stop
            }
            K::F1 | K::F2 | K::F3 | K::F4 => {
                self.function_key(match key {
                    K::F1 => 0,
                    K::F2 => 1,
                    K::F3 => 2,
                    _ => 3,
                });
                stop
            }
            K::BackSpace if self.entry.text().is_empty() && self.open.borrow().dmenu.is_none() => {
                if self.open.borrow().open_with.is_some() || self.open.borrow().acts_of.is_some() {
                    return stop;
                }
                // Backspace on an empty mode steps out to the mixed box.
                if self.open.borrow().base != Mode::All {
                    self.enter(Mode::All);
                }
                stop
            }
            _ if alt && !ctrl && key.to_lower() == K::j => {
                self.toggle_acts();
                stop
            }
            _ if ctrl && !alt => {
                let Some(c) = key.to_lower().to_unicode() else {
                    return glib::Propagation::Proceed;
                };
                // Row-specific Ctrl bindings (e.g. Ctrl+P to pin a clip) take
                // priority over emacs-style list stepping.
                let has = self
                    .shown
                    .borrow()
                    .get(self.selected.get())
                    .is_some_and(|it| it.action_for(Key::Ctrl(c)).is_some());
                if has {
                    let repeat = self.ctrl_key_down.replace(Some(c)) == Some(c);
                    self.activate(Key::Ctrl(c), repeat);
                    return stop;
                }
                match c {
                    'n' | 'j' => {
                        self.step(1, false);
                        stop
                    }
                    'p' | 'k' => {
                        self.step(-1, false);
                        stop
                    }
                    _ => glib::Propagation::Proceed,
                }
            }
            _ => glib::Propagation::Proceed,
        }
    }

    /// The screen Tab goes to from what is on show. None in a dmenu, which
    /// is a question to answer, and in Alt+Tab, where Tab steps windows.
    fn tab_to(&self, back: bool) -> Option<Mode> {
        let o = self.open.borrow();
        if o.dmenu.is_some() || o.alt_tab || o.open_with.is_some() {
            return None;
        }
        Some(query::parse(&self.entry.text(), o.base).mode.neighbor(back))
    }

    /// Switches the open box to `mode`, from its first row.
    fn enter(self: &Rc<Self>, mode: Mode) {
        self.cancel_files_timer();
        self.preview.reset(false);
        {
            let mut o = self.open.borrow_mut();
            o.base = mode;
            o.acts_of = None;
            o.open_with = None;
        }
        self.again.borrow_mut().reset();
        self.entry.set_placeholder_text(Some(mode.placeholder()));
        self.selected.set(0);
        self.suppress_changed.set(true);
        self.entry.set_text("");
        self.suppress_changed.set(false);
        self.cur_mode.set(mode);
        self.refresh_for(mode);
        self.render();
        self.scroller.vadjustment().set_value(0.0);
        if mode == Mode::Yard {
            self.keep_yard_fresh();
        }
        if matches!(mode, Mode::Transcripts | Mode::MarkNote | Mode::All) {
            self.keep_logbook_fresh();
        }
        // After a click on a row, typing still searches.
        self.entry.grab_focus_without_selecting();
    }

    fn toggle_acts(self: &Rc<Self>) {
        if self.open.borrow().open_with.is_some() {
            self.leave_open_with();
            return;
        }
        if self.open.borrow().acts_of.is_some() {
            self.leave_acts();
            return;
        }
        let cur = self.shown.borrow().get(self.selected.get()).cloned();
        if let Some(it) = cur
            .as_ref()
            .filter(|it| it.source == Source::File && it.id.starts_with("file:"))
            .cloned()
        {
            self.enter_open_with(it);
            return;
        } else if let Some(it) = cur.filter(|it| it.acts.len() > 1) {
            let mut o = self.open.borrow_mut();
            o.acts_of = Some(it);
            o.acts_row = self.selected.get();
        } else {
            return;
        }
        self.preview.reset(false);
        self.selected.set(0);
        self.render();
    }

    /// Back from a row's actions to the row.
    fn leave_acts(self: &Rc<Self>) {
        let Some((it, row)) = ({
            let mut o = self.open.borrow_mut();
            let row = o.acts_row;
            o.acts_of.take().map(|it| (it, row))
        }) else {
            return;
        };
        self.preview.reset(false);
        self.selected.set(row);
        self.render();
        let at = row_now(&self.shown.borrow(), &it);
        if let Some(i) = at {
            self.select(i);
        }
    }

    fn enter_open_with(self: &Rc<Self>, it: Item) {
        let Some(raw_path) = it.id.strip_prefix("file:") else {
            return;
        };
        let path = PathBuf::from(raw_path);
        let work_dir = it
            .acts
            .iter()
            .find_map(|a| match &a.action {
                Action::Terminal { dir: Some(d), .. } => Some(d.clone()),
                _ => None,
            })
            .or_else(|| path.parent().map(std::path::Path::to_path_buf));
        let private = it.private;
        let prev_query = self.entry.text().to_string();
        let prev_selected = self.selected.get();
        let prev_selected_id = Some(it.id.clone());
        let token = self.open_with_gen.get().wrapping_add(1);
        self.open_with_gen.set(token);
        let epoch = self.open_epoch.get();
        let placeholder = if private {
            "Filter apps…".to_owned()
        } else {
            format!("Filter apps for {}…", it.title)
        };
        self.suppress_changed.set(true);
        self.entry.set_text("");
        self.suppress_changed.set(false);
        self.entry.set_placeholder_text(Some(&placeholder));
        self.open.borrow_mut().acts_of = None;
        self.open.borrow_mut().open_with = Some(OpenWithState {
            target: it,
            path: path.clone(),
            work_dir,
            private,
            mime: String::new(),
            current_default: None,
            loading: true,
            prev_query,
            prev_selected,
            prev_selected_id,
            token,
        });
        if self.data.borrow().desktop_entries.is_none() {
            ask(&self.pool, &self.tx, || vec![sources::apps()]);
        }
        let tx = self.tx.clone();
        self.pool.spawn(move || {
            let (mime, current_default) = sources::probe_open_with(&path);
            let _ = tx.send_blocking(Msg::OpenWithReady {
                epoch,
                token,
                mime,
                current_default,
            });
        });
        self.preview.reset(false);
        self.selected.set(0);
        self.render();
        self.entry.grab_focus_without_selecting();
    }

    fn leave_open_with(self: &Rc<Self>) {
        let Some(ow) = self.open.borrow_mut().open_with.take() else {
            return;
        };
        let base = self.open.borrow().base;
        self.suppress_changed.set(true);
        self.entry.set_text(&ow.prev_query);
        self.entry.set_position(-1);
        self.suppress_changed.set(false);
        self.entry.set_placeholder_text(Some(base.placeholder()));
        self.preview.reset(false);
        self.selected.set(ow.prev_selected);
        self.render();
        let idx = rows::reselect_index(
            &self.shown.borrow(),
            ow.prev_selected_id.as_deref(),
            ow.prev_selected,
        );
        if idx != self.selected.get() {
            self.select(idx);
        }
        self.entry.grab_focus_without_selecting();
    }

    // ------------------------------------------------------------ doing

    /// A click on a row or tile. The second click of a double click is not
    /// an answer to what the first one asked.
    fn click(self: &Rc<Self>, i: usize, key: Key, presses: i32) {
        if self.view() == View::Tiles {
            // A click is plain enough: what was typed no longer matters.
            self.entry.set_text("");
        }
        self.selected.set(i);
        self.mark_selected();
        // It is about the row under the pointer, even if a search is on its
        // way.
        self.act_on_selected(key, presses > 1);
    }

    /// Runs what `key` does on the selected row. `repeat`: the key is held
    /// down or the click is part of a double click, so it can't confirm.
    fn activate(self: &Rc<Self>, key: Key, repeat: bool) {
        // What is on show answers an earlier query: the key waits.
        if self.stale.get() && self.view() == View::List && !self.open.borrow().busy {
            self.waiting_key.set(Some(key));
            return;
        }
        self.act_on_selected(key, repeat);
    }

    fn act_on_selected(self: &Rc<Self>, key: Key, repeat: bool) {
        // An Enter still waiting for its search is not pressed on top of it.
        self.waiting_key.set(None);
        if self.open.borrow().busy {
            return;
        }
        if repeat && key == Key::Enter && self.open.borrow().open_with.is_some() {
            return;
        }
        // Nothing typed finds this tile, so Enter is not about it.
        if self.view() == View::Tiles && self.off.borrow().get(self.selected.get()) == Some(&true) {
            return;
        }
        let Some(it) = self.shown.borrow().get(self.selected.get()).cloned() else {
            return;
        };
        let Some(act) = it.action_for(key).cloned() else {
            if key != Key::Enter {
                self.notice.flash(
                    &format!("{} does nothing here", key.label()),
                    NoticeTone::Info,
                    NoticeTone::Info.lasts(),
                );
            }
            return;
        };
        // A hidden private row still works: the title is hidden, not the row.
        let what = press_id(&it, &act.label);
        match act.action {
            Action::Again { warn, then } => {
                let now = Instant::now();
                if repeat && self.again.borrow().armed(now) == Some(&what) {
                    return;
                }
                let confirmed = self.again.borrow_mut().press(&what, now);
                if confirmed {
                    self.run(&it, *then);
                } else {
                    // A first press starts over: what the last pair was told
                    // is not on show now.
                    self.open.borrow_mut().leave_asks = None;
                    self.ask_again(&warn);
                }
            }
            // One press, one row: a held key would go on to the next.
            Action::SetDefaultApp { .. }
            | Action::ClipForget(_)
            | Action::ClipPin(_)
            | Action::CloseWindow(_)
                if repeat => {}
            a => {
                self.again.borrow_mut().reset();
                self.run(&it, a);
            }
        }
    }

    /// Says what the armed press asks, until it stops counting.
    fn ask_again(self: &Rc<Self>, warn: &str) {
        {
            {
                if self.view() == View::Tiles {
                    self.say_tiles();
                    // The tile stops asking when a second press stops counting.
                    let w = Rc::downgrade(self);
                    glib::timeout_add_local_once(
                        bar_anchor::widgets::AGAIN + Duration::from_millis(20),
                        move || {
                            if let Some(d) = w.upgrade() {
                                d.say_tiles();
                            }
                        },
                    );
                } else {
                    self.notice
                        .flash(warn, NoticeTone::Error, bar_anchor::widgets::AGAIN);
                }
            }
        }
    }

    fn run(self: &Rc<Self>, it: &Item, action: Action) {
        let cfg = self.cfg.borrow().clone();
        let remember = !matches!(
            it.source,
            Source::Line | Source::Calc | Source::Web | Source::Run | Source::Capture
        ) && !it.id.ends_with(":empty")
            && !it.id.starts_with("openwith:")
            && !matches!(
                action,
                Action::Say(_)
                    | Action::Query(_)
                    | Action::Mode(_)
                    | Action::ClipForget(_)
                    | Action::ClipPin(_)
                    | Action::SetDefaultApp { .. }
            );
        if remember {
            let snap = {
                let mut h = self.history.borrow_mut();
                h.pick(&it.id, time::now());
                h.clone()
            };
            self.history_saver.send(snap);
        }
        let closes = action.closes();
        let is_copy_toast = matches!(
            action,
            Action::Copy { .. } | Action::CopyMemoryContext { .. } | Action::SendAgent { .. }
        );
        // Its row goes or changes, so the actions listed for it do too.
        if matches!(
            action,
            Action::ClipForget(_) | Action::ClipPin(_) | Action::CloseWindow(_)
        ) {
            self.leave_acts();
        }
        let mut paste = false;
        let result: Result<(), String> = match action {
            Action::Spawn { argv, dir } => concourse_core::proc::detach(&argv, dir.as_deref())
                .map_err(|e| format!("{}: {e}", argv.first().cloned().unwrap_or_default())),
            Action::Run { argv, dir } => {
                self.open.borrow_mut().busy = true;
                self.footer_hints();
                let tx = self.tx.clone();
                let epoch = self.run_gen.get();
                std::thread::spawn(move || {
                    let mut c = concourse_core::proc::command(&argv[0]);
                    c.args(&argv[1..]);
                    if let Some(d) = dir {
                        c.current_dir(d);
                    }
                    let r = match c.stdin(std::process::Stdio::null()).output() {
                        Ok(o) if o.status.success() => Ok(()),
                        Ok(o) => {
                            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
                            let e = if e.is_empty() {
                                String::from_utf8_lossy(&o.stdout).trim().to_string()
                            } else {
                                e
                            };
                            Err(concourse_core::text::one_line(&e, 300))
                        }
                        Err(e) => Err(format!("{}: {e}", argv[0])),
                    };
                    let _ = tx.send_blocking(Msg::Ran(epoch, r));
                });
                Ok(())
            }
            Action::Launch {
                argv,
                terminal,
                dir,
                ..
            } => act::launch(&cfg, &argv, terminal, dir.as_deref()),
            Action::SetDefaultApp {
                mime,
                desktop_id,
                app_name,
            } => {
                self.open.borrow_mut().busy = true;
                self.footer_hints();
                let epoch = self.open_epoch.get();
                let token = self
                    .open
                    .borrow()
                    .open_with
                    .as_ref()
                    .map_or(0, |ow| ow.token);
                let tx = self.tx.clone();
                self.pool.spawn(move || {
                    let result = act::set_default_app(&mime, &desktop_id).map(|warning| {
                        let resolved = sources::query_default_app(&mime)
                            .or_else(|| warning.is_none().then(|| desktop_id.clone()));
                        (warning, resolved)
                    });
                    let _ = tx.send_blocking(Msg::DefaultSet {
                        epoch,
                        token,
                        mime,
                        desktop_id,
                        app_name,
                        result,
                    });
                });
                Ok(())
            }
            Action::Terminal { line, dir } => act::terminal(&cfg, &line, dir.as_deref()),
            Action::Dispatch(expr) => act::dispatch(&expr),
            Action::Leave { how, mut shown } => {
                let what = it
                    .acts
                    .iter()
                    .find(|a| {
                        matches!(&a.action, Action::Again { then, .. }
                            if matches!(**then, Action::Leave { how: h, .. } if h == how))
                    })
                    .map(|a| press_id(it, &a.label))
                    .unwrap_or_default();
                // What was said about another way out was not said about this.
                if let Some((w, _, more)) = &self.open.borrow().leave_asks
                    && *w == what
                {
                    shown.extend(more.iter().cloned());
                }
                self.open.borrow_mut().busy = true;
                self.footer_hints();
                let (tx, epoch) = (self.tx.clone(), self.run_gen.get());
                std::thread::spawn(move || {
                    let msg = match act::leave(how, &shown) {
                        Ok(Some(ask)) => Msg::LeaveAsks(epoch, what, ask),
                        Ok(None) => Msg::Ran(epoch, Ok(())),
                        Err(e) => Msg::Ran(epoch, Err(e)),
                    };
                    let _ = tx.send_blocking(msg);
                });
                Ok(())
            }
            Action::Copy { text, paste: p } => {
                paste = p;
                act::copy(text.as_bytes(), None)
            }
            Action::Clip { hash, paste: p } => {
                paste = p;
                let store = Store::new(paths::clip_dir());
                match store.list(time::now()).into_iter().find(|e| e.hash == hash) {
                    Some(e) => match std::fs::read(store.blob(&e)) {
                        Ok(bytes) => act::copy(&bytes, clip::mime_of(&bytes)),
                        Err(err) => Err(format!("clipboard history: {err}")),
                    },
                    None => Err("that entry is gone".into()),
                }
            }
            Action::ClipPin(hash) => {
                let r = Store::with(paths::clip_dir(), &cfg.clip)
                    .set_pinned(&hash, None, time::now())
                    .map(|to| {
                        self.clip_gen.set(self.clip_gen.get().wrapping_add(1));
                        let mut d = self.data.borrow_mut();
                        d.clip_ver += 1;
                        if let Some(cache) = d.clip_cache.as_mut().map(Arc::make_mut) {
                            // As the store has it: an unpinned secret's time
                            // starts again.
                            let until = time::now() + cfg.clip.secret_minutes as f64 * 60.0;
                            for e in cache.entries.iter_mut().filter(|e| e.hash == hash) {
                                e.secret = e.is_secret();
                                e.pinned = to;
                                e.expires = (e.secret && !to).then_some(until);
                            }
                        }
                        d.asked.remove("clips");
                    })
                    .map_err(|e| e.to_string());
                self.render();
                r
            }
            Action::ClipForget(hash) => {
                let store = Store::new(paths::clip_dir());
                let blob_path = self
                    .data
                    .borrow()
                    .clip_cache
                    .as_ref()
                    .and_then(|c| c.entries.iter().find(|e| e.hash == hash))
                    .map(|e| store.blob(e));
                let r = store
                    .forget(&hash, time::now())
                    .map(|()| {
                        self.clip_gen.set(self.clip_gen.get().wrapping_add(1));
                        let mut d = self.data.borrow_mut();
                        d.clip_ver += 1;
                        if let Some(cache) = d.clip_cache.as_mut().map(Arc::make_mut) {
                            cache.entries.retain(|e| e.hash != hash);
                            cache.excerpts.remove(&hash);
                        }
                        d.asked.remove("clips");
                    })
                    .map_err(|e| e.to_string());
                if let Some(p) = blob_path {
                    self.evict_thumb(&p);
                }
                self.render();
                r
            }
            Action::Focus(addr) => act::focus_window(&addr),
            Action::CloseWindow(addr) => {
                let r = act::close_window(&addr);
                // The list catches up once the window is gone.
                let w = Rc::downgrade(self);
                glib::timeout_add_local_once(Duration::from_millis(250), move || {
                    if let Some(d) = w.upgrade() {
                        let tx = d.tx.clone();
                        d.pool.spawn(move || {
                            let _ =
                                tx.send_blocking(Msg::WindowsRefreshed(sources::windows_only()));
                        });
                    }
                });
                r
            }
            Action::Bring(addr) => {
                let ws = self.here.borrow().workspace;
                act::bring_window(&addr, ws)
            }
            Action::Pick(i) => {
                self.answer(Some(i));
                Ok(())
            }
            Action::Say(s) => {
                self.notice
                    .flash(&s, NoticeTone::Info, NoticeTone::Info.lasts());
                Ok(())
            }
            Action::Query(q) => {
                // Its prefix is read only by the mixed box.
                {
                    let mut o = self.open.borrow_mut();
                    o.base = Mode::All;
                    o.acts_of = None;
                }
                self.selected.set(0);
                self.suppress_changed.set(true);
                self.entry.set_text(&q);
                self.suppress_changed.set(false);
                self.entry.set_position(-1);
                self.render();
                Ok(())
            }
            Action::Mode(m) => {
                self.enter(m);
                Ok(())
            }
            Action::OpenEditor {
                path,
                line,
                workspace,
            } => {
                let windows = self.here.borrow().windows.clone();
                let cfg_c = cfg.clone();
                self.pool.spawn(move || {
                    if let Err(e) = act::open_editor(&cfg_c, &windows, &path, line, workspace) {
                        act::notify(&e);
                    }
                });
                Ok(())
            }
            Action::SendAgent { text } => {
                paste = act::is_agent_window(&cfg, &self.here.borrow().class);
                act::copy(text.as_bytes(), None)
            }
            Action::DocForAgent { path, line, send } => {
                let cached =
                    self.data.borrow().docs.as_ref().and_then(|docs| {
                        docs.iter().find(|d| d.path == path).map(|d| d.body.clone())
                    });
                let body = cached.or_else(|| std::fs::read_to_string(&path).ok());
                match body {
                    Some(b) => {
                        let text = docs::format_body_for_agent(&path, &b, line, false);
                        if send {
                            paste = act::is_agent_window(&cfg, &self.here.borrow().class);
                        }
                        act::copy(text.as_bytes(), None)
                    }
                    None => Err(format!("{}: cannot read note", path.display())),
                }
            }
            Action::MeetingCopy(mc) => {
                let concourse_core::item::MeetingCopy {
                    recording,
                    title,
                    transcript_only,
                } = *mc;
                if transcript_only {
                    match recording
                        .transcript_path
                        .as_deref()
                        .and_then(|p| std::fs::read_to_string(p).ok())
                    {
                        Some(tx) => act::copy(lamps::clean_transcript(&tx).as_bytes(), None),
                        None => Err("transcript unavailable".into()),
                    }
                } else {
                    let marks = lamps::read_meeting_marks(std::path::Path::new(&recording.path));
                    let brief = recording
                        .brief_path
                        .as_deref()
                        .and_then(|p| std::fs::read_to_string(p).ok());
                    let tx = recording
                        .transcript_path
                        .as_deref()
                        .and_then(|p| std::fs::read_to_string(p).ok());
                    let text = lamps::format_meeting_for_agent(
                        &title,
                        &recording,
                        brief.as_deref(),
                        &marks,
                        tx.as_deref(),
                    );
                    act::copy(text.as_bytes(), None)
                }
            }
            Action::CaptureNote(cn) => {
                let concourse_core::item::CaptureNote {
                    target,
                    heading,
                    formatted_line,
                    create,
                    open_after,
                    copy_after,
                } = *cn;
                match capture::apply(&target, heading.as_deref(), &formatted_line, create) {
                    Ok(line_no) => {
                        self.data.borrow_mut().asked.remove("docs");
                        if copy_after {
                            let _ = act::copy(formatted_line.as_bytes(), None);
                        }
                        if open_after {
                            let _ = act::open_editor(
                                &cfg,
                                &self.here.borrow().windows,
                                &target,
                                Some(line_no),
                                cfg.launch.editor_workspace,
                            );
                        }
                        Ok(())
                    }
                    Err(e) => Err(format!("capture: {e}")),
                }
            }
            Action::SaveMeetingNote(sm) => {
                let concourse_core::item::SaveMeetingNote {
                    recording_path,
                    title,
                    started,
                    brief_path,
                    transcript_path,
                    marks,
                } = *sm;
                let marks = if marks.is_empty() {
                    lamps::read_meeting_marks(&recording_path)
                } else {
                    marks
                };
                let root = paths::expand(&cfg.notes.root);
                match capture::save_meeting_note(
                    &root,
                    &title,
                    started,
                    brief_path.as_deref(),
                    transcript_path.as_deref(),
                    &marks,
                ) {
                    Ok(dest) => {
                        self.data.borrow_mut().asked.remove("docs");
                        act::open_editor(
                            &cfg,
                            &self.here.borrow().windows,
                            &dest,
                            None,
                            cfg.launch.editor_workspace,
                        )
                    }
                    Err(e) => Err(format!("save meeting note: {e}")),
                }
            }
            Action::OpenMemoryWindow { query } => {
                let exe = std::env::current_exe()
                    .ok()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "concourse-board".into());
                let mut argv = vec![exe, "--window".into(), "--mode".into(), "memory".into()];
                if !query.trim().is_empty() {
                    argv.push("--query".into());
                    argv.push(query);
                }
                concourse_core::proc::detach(&argv, None)
                    .map_err(|e| format!("open memory window: {e}"))
            }
            Action::CopyMemoryContext {
                session_id,
                focus_seq,
                send,
            } => {
                match memory::format_context_for_agent(&paths::memory_db(), &session_id, focus_seq)
                {
                    Some(text) => {
                        if send {
                            paste = act::is_agent_window(&cfg, &self.here.borrow().class);
                        }
                        act::copy(text.as_bytes(), None)
                    }
                    None => Err("session context unavailable".into()),
                }
            }
            Action::OpenT3Thread { thread_id, cwd } => {
                let t3_win = self
                    .here
                    .borrow()
                    .windows
                    .iter()
                    .find(|c| c.class.eq_ignore_ascii_case("com.t3tools.T3Code"))
                    .map(|c| c.address.clone());
                if let Some(addr) = t3_win {
                    let _ = act::copy(thread_id.as_bytes(), None);
                    act::focus_window(&addr)
                } else {
                    let uri = format!("t3code://thread/{thread_id}");
                    if concourse_core::proc::detach(&["xdg-open".into(), uri], None).is_ok() {
                        Ok(())
                    } else if let Some(dir) = cwd.filter(|d| d.is_dir()) {
                        act::terminal(&cfg, "", Some(&dir))
                    } else {
                        act::copy(thread_id.as_bytes(), None)
                    }
                }
            }
            Action::Again { then, .. } => {
                self.run(it, *then);
                return;
            }
        };
        match result {
            Err(e) => self
                .notice
                .flash(&e, NoticeTone::Error, NoticeTone::Error.lasts()),
            Ok(()) if closes && self.window_mode => {
                if is_copy_toast {
                    self.notice.flash(
                        "Copied to clipboard",
                        NoticeTone::Info,
                        NoticeTone::Info.lasts(),
                    );
                }
            }
            Ok(()) if closes => {
                self.drawer.close(Close::Asked);
                if paste {
                    let class = self.here.borrow().class.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(140));
                        if let Err(e) = act::paste(&cfg, &class) {
                            act::notify(&e);
                        }
                    });
                }
            }
            Ok(()) => {}
        }
    }
}

struct FileJobSpec {
    mixed: bool,
    index: Arc<FileIndex>,
    index_ver: u64,
    text: String,
    now: f64,
    work: Vec<PathBuf>,
    limit: usize,
    cfg: Config,
    workspace: i64,
}

/// The sheet's font sizes again for the suite's larger scales, which put a
/// class on the window.
fn scrim(cfg: &Config) -> Scrim {
    match cfg.board.scrim {
        None => Scrim::Auto,
        Some(true) => Scrim::Strong,
        Some(false) => Scrim::Off,
    }
}

/// The entries `text` finds, best first.
fn clip_hits(
    cache: &ClipCache,
    filter: ClipFilter,
    text: &str,
    max: usize,
    now: f64,
) -> Vec<clip::Entry> {
    let kept: Vec<&clip::Entry> = cache
        .entries
        .iter()
        .filter(|e| e.alive(now) && filter.matches(e))
        .collect();
    let words: Vec<(String, String)> = kept
        .iter()
        .map(|e| {
            let (title, label) = match clip::classify(e, None) {
                ClipKind::Image => (
                    match e.dims {
                        Some((w, h)) => format!("Screenshot · {w} x {h}"),
                        None => "Screenshot".into(),
                    },
                    "image",
                ),
                ClipKind::Color(..) => (e.shown(), "color"),
                ClipKind::Url => (e.shown(), "link url"),
                ClipKind::Secret => (e.shown(), "secret token"),
                ClipKind::Code => (e.shown(), "code text"),
                ClipKind::Text => (e.shown(), "text"),
            };
            (title, format!("{} {label}", e.from))
        })
        .collect();
    let cands: Vec<(usize, matcher::Candidate<'_>)> = kept
        .iter()
        .zip(&words)
        .enumerate()
        .map(|(i, (e, (title, hay)))| {
            let c = matcher::Candidate {
                title,
                hay,
                extra_hay: cache.excerpts.get(&e.hash).map_or("", Arc::as_ref),
                source: Source::Clip,
                boost: if e.pinned { 0.5 } else { 0.0 },
            };
            (i, c)
        })
        .collect();
    matcher::rank_candidates_slice_top(&cands, text, max, |_| 0.0)
        .into_iter()
        .map(|i| kept[i].clone())
        .collect()
}

/// Where the row `was` is now. Two windows of one app share an id: what Enter
/// does tells them apart, and one that closed leaves its place to the next.
fn row_now(items: &[Item], was: &Item) -> Option<usize> {
    let enter = |it: &Item| it.action_for(Key::Enter).map(|a| a.action.clone());
    let same = |it: &Item| it.id == was.id;
    items
        .iter()
        .position(|it| same(it) && enter(it) == enter(was))
        .or_else(|| {
            (was.source != Source::Window)
                .then(|| items.iter().position(same))
                .flatten()
        })
}

fn find_again_action(items: &[Item], armed: &str) -> Option<Action> {
    items.iter().find_map(|it| {
        it.acts.iter().find_map(|a| match &a.action {
            Action::Again { .. } if press_id(it, &a.label) == armed => Some(a.action.clone()),
            _ => None,
        })
    })
}

fn part_used_in(part: &Part, mode: Mode) -> bool {
    match part {
        Part::Daemon(_) => true,
        Part::Apps { .. } => matches!(mode, Mode::All | Mode::Apps | Mode::Files),
        Part::Binds(_) => mode == Mode::All,
        Part::YardAll { .. } => matches!(mode, Mode::All | Mode::Yard | Mode::Power),
        Part::Cards(_) => matches!(mode, Mode::All | Mode::Add),
        Part::Repos(_) => matches!(mode, Mode::All | Mode::Files),
        Part::Agenda(_) => matches!(
            mode,
            Mode::All | Mode::Transcripts | Mode::MarkNote | Mode::Memory
        ),
        Part::Tannoy(_) | Part::Tablet(_) => mode == Mode::All,
        Part::Layover(_) => matches!(mode, Mode::All | Mode::Power),
        Part::Files(_) => matches!(mode, Mode::All | Mode::Files),
        Part::Clips(_, _) => mode == Mode::Clip,
        Part::Docs(_) => matches!(mode, Mode::All | Mode::Notes | Mode::Capture | Mode::Memory),
        Part::MemoryStats(_) => mode == Mode::Memory,
        Part::Symbols(_) => mode == Mode::Symbols,
        Part::Notifs(_) => mode == Mode::Notifs,
        Part::Preflight(_) => mode == Mode::Power,
        Part::Logbook(_) => matches!(
            mode,
            Mode::All | Mode::Transcripts | Mode::MarkNote | Mode::Memory | Mode::Power
        ),
    }
}

fn strip_marker_runs(raw: &str, max_chars: usize) -> (String, Vec<(u32, u32)>) {
    let mut out = String::with_capacity(raw.len().min(max_chars * 4));
    let mut runs = Vec::new();
    let mut run_start: Option<u32> = None;
    let mut count = 0usize;
    let mut truncated = false;
    let mut prev_space = false;

    for ch in raw.chars() {
        match ch {
            '\x01' => {
                if run_start.is_none() {
                    run_start = Some(out.len() as u32);
                }
            }
            '\x02' => {
                if let Some(s) = run_start.take()
                    && out.len() as u32 > s
                {
                    runs.push((s, out.len() as u32));
                }
            }
            c if c == '\n' || c == '\r' || c == '\t' || c == ' ' => {
                if !prev_space && count < max_chars {
                    out.push(' ');
                    count += 1;
                    prev_space = true;
                }
            }
            c => {
                if count >= max_chars {
                    truncated = true;
                    break;
                }
                out.push(c);
                count += 1;
                prev_space = false;
            }
        }
    }
    if let Some(s) = run_start
        && out.len() as u32 > s
    {
        runs.push((s, out.len() as u32));
    }
    if truncated {
        out.push('…');
    }
    (out, runs)
}

fn snippet_highlight_attrs(runs: &[(u32, u32)], r16: u16, g16: u16, b16: u16) -> pango::AttrList {
    let attrs = pango::AttrList::new();
    for &(s, e) in runs {
        if e > s {
            let mut w = pango::AttrInt::new_weight(pango::Weight::Bold);
            w.set_start_index(s);
            w.set_end_index(e);
            attrs.insert(w);

            let mut c = pango::AttrColor::new_foreground(r16, g16, b16);
            c.set_start_index(s);
            c.set_end_index(e);
            attrs.insert(c);
        }
    }
    attrs
}

fn highlight_attrs(
    title: &str,
    runs: &[(usize, usize)],
    r16: u16,
    g16: u16,
    b16: u16,
) -> pango::AttrList {
    let attrs = pango::AttrList::new();
    let mut char_pos = 0usize;
    let mut byte_pos = 0usize;
    let mut chars = title.char_indices();
    let mut advance_to = |target: usize| {
        while char_pos < target {
            let Some((_, ch)) = chars.next() else {
                break;
            };
            byte_pos += ch.len_utf8();
            char_pos += 1;
        }
        byte_pos as u32
    };
    for &(start, end) in runs {
        let s_byte = advance_to(start);
        let e_byte = advance_to(end);
        if e_byte > s_byte {
            let mut w = pango::AttrInt::new_weight(pango::Weight::Heavy);
            w.set_start_index(s_byte);
            w.set_end_index(e_byte);
            attrs.insert(w);

            let mut u = pango::AttrInt::new_underline(pango::Underline::Single);
            u.set_start_index(s_byte);
            u.set_end_index(e_byte);
            attrs.insert(u);

            let mut c = pango::AttrColor::new_foreground(r16, g16, b16);
            c.set_start_index(s_byte);
            c.set_end_index(e_byte);
            attrs.insert(c);
        }
    }
    attrs
}

/// Returns `true` when Roundhouse has a live `rh updates run` transaction.
fn roundhouse_update_active() -> bool {
    #[cfg(target_os = "linux")]
    {
        let state = std::env::var_os("XDG_STATE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")));
        let Some(path) = state.map(|s| s.join("roundhouse/update-run.json")) else {
            return false;
        };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return false;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return false;
        };
        let live_state = matches!(
            v.get("state").and_then(|s| s.as_str()),
            Some("queued" | "running" | "waiting")
        );
        let pid = v.get("pid").and_then(|p| p.as_u64()).unwrap_or(0);
        if !live_state || pid == 0 {
            return false;
        }
        let pid_start = v.get("pid_start").and_then(|p| p.as_u64()).unwrap_or(0);
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        let Some((_, after)) = stat.rsplit_once(')') else {
            return false;
        };
        let Some(actual_start) = after
            .split_whitespace()
            .nth(19)
            .and_then(|s| s.parse::<u64>().ok())
        else {
            return false;
        };
        pid_start == 0 || actual_start == pid_start
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// What a first press is remembered by.
fn press_id(it: &Item, label: &str) -> String {
    format!("{}#{label}", it.id)
}

fn say(title: &str, sub: &str) -> Item {
    Item::new("say:empty", Source::Verb, title)
        .sub(sub)
        .text_icon("·", Tone::Dim)
}

/// Whether Alt is down now, as the seat's keyboard reports it.
fn alt_held(w: &gtk::ApplicationWindow) -> bool {
    WidgetExt::display(w)
        .default_seat()
        .and_then(|s| s.keyboard())
        .is_some_and(|k| k.modifier_state().contains(gdk::ModifierType::ALT_MASK))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stylesheet_has_no_hex_colors() {
        assert_eq!(
            bar_anchor::kit::has_hex_color(APP_CSS),
            None,
            "style.css must use only @ba_* tokens"
        );
    }

    #[test]
    #[ignore = "requires an isolated display (xvfb-run / broadway)"]
    fn drawer_audit_fits_width_and_font_floor() {
        if gtk::init().is_err() {
            return;
        }
        let app = gtk::Application::new(None::<&str>, gtk::gio::ApplicationFlags::NON_UNIQUE);
        let _ = app.register(None::<&gtk::gio::Cancellable>);
        let ctx = glib::MainContext::default();
        let pump = |ms: u64| {
            let done = Rc::new(Cell::new(false));
            let d = done.clone();
            glib::timeout_add_local_once(Duration::from_millis(ms), move || d.set(true));
            while !done.get() {
                ctx.iteration(true);
            }
        };
        let Some(display) = gdk::Display::default() else {
            return;
        };
        for (scale_name, scale, is_large) in [
            ("default", bar_anchor::config::Scale::Default, false),
            ("large", bar_anchor::config::Scale::Large, true),
        ] {
            let bcfg = bar_anchor::config::Config {
                scale,
                ..bar_anchor::config::Config::default()
            };
            let prov = gtk::CssProvider::new();
            if is_large {
                prov.load_from_string(&bar_anchor::look::base_css_for(&bcfg));
                gtk::style_context_add_provider_for_display(
                    &display,
                    &prov,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 5,
                );
            }
            let (tx, _rx) = async_channel::unbounded();
            let b = Board::new(&app, tx, true, false);
            if is_large {
                b.drawer.window().add_css_class("scale-large");
            }
            b.drawer.window().present();
            pump(40);
            let base_w = b.cfg.borrow().board.width;
            let cap = bcfg.effective_width(base_w).round() as i32;
            let floor = bar_anchor::kit::DEFAULT_FONT_FLOOR_PX * scale.factor();
            bar_anchor::kit::assert_width_fit(&b.panel, cap, scale_name);
            bar_anchor::kit::assert_font_floor(&b.panel, floor, scale_name);
            b.drawer.window().destroy();
            if is_large {
                gtk::style_context_remove_provider_for_display(&display, &prov);
            }
        }
    }
}
