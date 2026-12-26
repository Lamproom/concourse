//! The box: a query line, the rows that answer it, and a footer that says
//! what the keys do to the selected row.

use crate::act;
use crate::footer::KeyFooter;
use crate::grid;
use crate::preview::{self, DecodedThumb, Preview, PreviewCtx, ThumbLoader};
use crate::sources::{self, ClipCache, Here, Part};
use crate::tiles::{Head, Said, TileView, drawing};
use bar_anchor::BarHint;
use bar_anchor::drawer::{Close, Drawer, Options, ToggleAction};
use bar_anchor::widgets::{Again, Notice, Tone as NoticeTone, clear, key_badge, label};
use concourse_core::capture::{self, CapturePlan};
use concourse_core::clip::{ClipFilter, Entry as ClipEntry, Kind, Store};
use concourse_core::config::{Config, View};
use concourse_core::docs::{self, Doc, DocHit};
use concourse_core::files::FileIndex;
use concourse_core::history::History;
use concourse_core::item::{Action, Icon, Item, Key, Source, Tone};
use concourse_core::lamps::{
    self, Card, Day, LogbookFilter, LogbookStatus, Notif, NotifQuery, Tablet, Tannoy, YardSummary,
    YardTask,
};
use concourse_core::protocol::{BoardCmd, Dmenu, Picked, Request, State};
use concourse_core::query::{self, Mode};
use concourse_core::repos::Repo;
use concourse_core::rows::{self, Ctx, Verbs};
use concourse_core::share::Verdict;
use concourse_core::symbols::{Symbol, SymbolGroup};
use concourse_core::tiles::{self, Dir};
use concourse_core::yard::{self, Place};
use concourse_core::{calc, files, matcher, paths, power, time};
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub enum Msg {
    /// Another app's drawer opened: close this one.
    OtherDrawerOpened,
    /// A command from `concourse`, with its connection (a dmenu answers on
    /// it).
    Cmd(BoardCmd, UnixStream),
    Part(Part),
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
    /// The focused window's working directory finished loading.
    Cwd(u64, Option<PathBuf>),
    /// A `Run` row finished.
    Ran(Result<(), String>),
    /// The screen share check after an open.
    ShareCheck(Option<State>),
    ConfigChanged,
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

#[derive(Default)]
struct Data {
    apps: Vec<Item>,
    binds: Vec<Item>,
    yard: Vec<YardTask>,
    summary: Option<YardSummary>,
    running: Vec<String>,
    cards: Vec<Card>,
    repos: Vec<Repo>,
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
    clip_cache: Option<ClipCache>,
    docs: Option<Arc<Vec<Doc>>>,
    symbols: Option<Arc<Vec<Symbol>>>,
    symbol_rows: Option<Rc<Vec<Item>>>,
    notifs: Option<Result<Vec<Notif>, String>>,
    notifs_since: String,
    logbook: Option<LogbookStatus>,
    transcripts: HashMap<String, Rc<String>>,
    state: Option<State>,
    /// When each source was last asked for.
    asked: HashMap<&'static str, Instant>,
}

/// One open's state, forgotten on close.
#[derive(Default)]
struct Open {
    base: Mode,
    alt_tab: bool,
    dmenu: Option<(Dmenu, UnixStream)>,
    /// Private rows are hidden: the screen is (or may be) shared.
    hidden: bool,
    /// The actions of this row are listed instead of the rows.
    acts_of: Option<Item>,
    busy: bool,
    /// The focused window's working directory, for a new task's project.
    cwd: Option<PathBuf>,
}

pub struct Board {
    app: gtk::Application,
    drawer: Rc<Drawer>,
    tx: async_channel::Sender<Msg>,
    cfg: RefCell<Config>,
    data: RefCell<Data>,
    here: RefCell<Here>,
    history: RefCell<History>,
    open: RefCell<Open>,
    shown: RefCell<Vec<Item>>,
    selected: Cell<usize>,
    row_widgets: RefCell<Vec<gtk::Box>>,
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
    again: RefCell<Again>,
    linger: RefCell<Option<glib::SourceId>>,
    thumb_loader: Rc<ThumbLoader>,
    thumb_gen: Cell<u64>,
    thumbs: RefCell<HashMap<PathBuf, Option<gdk::Texture>>>,
    thumb_pending: RefCell<HashMap<PathBuf, Vec<glib::WeakRef<gtk::Picture>>>>,
    files_gen: Arc<AtomicU64>,
    files_worker: RefCell<Option<std::sync::mpsc::Sender<FileJob>>>,
    /// `(index_ver, query, limit, rows)` for Mode::Files.
    files_result: RefCell<(u64, String, usize, Vec<Item>)>,
    /// The mixed box's file rows: `(index_ver, query, rows)`.
    mixed_files: RefCell<(u64, String, Vec<Item>)>,
    /// Currently dispatched file search `(mixed, index_ver, query, limit)`.
    files_inflight: RefCell<Option<(bool, u64, String, usize)>>,
    files_timer: RefCell<Option<glib::SourceId>>,
    cwd_gen: Cell<u64>,
    render_queued: Cell<bool>,
    suppress_changed: Cell<bool>,
    clip_filter: Cell<ClipFilter>,
    sym_group: Cell<SymbolGroup>,
    app_letter: RefCell<Option<String>>,
    note_folder: RefCell<Option<String>>,
    logbook_filter: Cell<LogbookFilter>,
    /// Latest note hits parallel to `shown` in Notes mode.
    shown_doc_hits: RefCell<Vec<DocHit>>,
    /// Latest capture plan for preview.
    cur_capture: RefCell<Option<CapturePlan>>,
    /// Clipboard entries parallel to the latest clip render, for preview lookup.
    clip_entries: RefCell<Vec<ClipEntry>>,
    /// Symbols parallel to `shown` when on the Symbols screen.
    shown_symbols: RefCell<Vec<Symbol>>,
    /// Last rendered mode, for preview/highlight/rail updates without full rebuilds.
    cur_mode: Cell<Mode>,
    /// Last typed text (without prefix) for fuzzy highlight markup.
    cur_query: RefCell<String>,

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
    scroller: gtk::ScrolledWindow,
    preview: Rc<Preview>,
    footer: KeyFooter,
}

fn ask<F>(tx: &async_channel::Sender<Msg>, f: F)
where
    F: FnOnce() -> Vec<Part> + Send + 'static,
{
    let tx = tx.clone();
    std::thread::spawn(move || {
        for p in f() {
            let _ = tx.send_blocking(Msg::Part(p));
        }
    });
}

impl Board {
    pub fn new(app: &gtk::Application, tx: async_channel::Sender<Msg>, plain: bool) -> Rc<Board> {
        let (cfg, problem) = Config::load();
        let width = cfg.board.width;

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
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroller.set_propagate_natural_height(true);
        scroller.set_max_content_height(LIST_HEIGHT);
        scroller.set_child(Some(&list));
        scroller.set_hexpand(true);
        scroller.set_vexpand(true);

        let thumb_loader = Rc::new(ThumbLoader::new(tx.clone()));
        let preview = Rc::new(Preview::new(thumb_loader.clone()));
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
        panel.append(notice.widget());
        panel.append(&banner);
        panel.append(&cards);
        panel.append(&content_row);
        panel.append(footer.widget());

        let scrim = if cfg.board.scrim {
            bar_anchor::drawer::Scrim::Strong
        } else {
            bar_anchor::drawer::Scrim::Off
        };
        let drawer = Drawer::new(
            app,
            &panel,
            Options {
                width: cfg.board.width,
                max_height: MAX_HEIGHT_SHARE,
                scrim,
                ..if plain {
                    Options {
                        layer: false,
                        join_drawers: false,
                        plain_size: (cfg.board.width as i32, 760),
                        ..Options::new("concourse", "Concourse")
                    }
                } else {
                    Options::new("concourse", "Concourse")
                }
            },
        );
        bar_anchor::look::install(
            drawer.window(),
            "concourse",
            APP_CSS,
            Some(paths::config_dir().join("style.css")),
        );

        let d = Rc::new(Board {
            app: app.clone(),
            drawer,
            tx,
            cfg: RefCell::new(cfg),
            data: RefCell::new(Data::default()),
            here: RefCell::new(Here::default()),
            history: RefCell::new(History::load(&paths::history_file())),
            open: RefCell::new(Open::default()),
            shown: RefCell::new(vec![]),
            selected: Cell::new(0),
            row_widgets: RefCell::new(vec![]),
            tiles: RefCell::new(None),
            off: RefCell::new(vec![]),
            yard_head: RefCell::new((vec![], vec![])),
            built_head: RefCell::new(None),
            ticking: Cell::new(false),
            lb_ticking: Cell::new(false),
            width: Cell::new(width),
            typed: Cell::new(false),
            enter_down: Cell::new(false),
            again: RefCell::new(Again::default()),
            linger: RefCell::new(None),
            thumb_loader,
            thumb_gen: Cell::new(0),
            thumbs: RefCell::new(HashMap::new()),
            thumb_pending: RefCell::new(HashMap::new()),
            files_gen: Arc::new(AtomicU64::new(0)),
            files_worker: RefCell::new(None),
            files_result: RefCell::new((0, String::new(), 0, vec![])),
            mixed_files: RefCell::new((0, String::new(), vec![])),
            files_inflight: RefCell::new(None),
            files_timer: RefCell::new(None),
            cwd_gen: Cell::new(0),
            render_queued: Cell::new(false),
            suppress_changed: Cell::new(false),
            clip_filter: Cell::new(ClipFilter::All),
            sym_group: Cell::new(SymbolGroup::All),
            app_letter: RefCell::new(None),
            note_folder: RefCell::new(None),
            logbook_filter: Cell::new(LogbookFilter::All),
            shown_doc_hits: RefCell::new(vec![]),
            cur_capture: RefCell::new(None),
            clip_entries: RefCell::new(vec![]),
            shown_symbols: RefCell::new(vec![]),
            cur_mode: Cell::new(Mode::All),
            cur_query: RefCell::new(String::new()),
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
            scroller,
            preview,
            footer,
        });
        d.connect();
        d.refresh_for(Mode::All, true);
        d
    }

    pub fn drawer(&self) -> &Rc<Drawer> {
        &self.drawer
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
                d.again.borrow_mut().reset();
                d.render();
            }
        });
        // The chip steps out of a mode, as Backspace does, for a mouse.
        let click = gtk::GestureClick::new();
        let w = Rc::downgrade(self);
        click.connect_released(move |_, _, _, _| {
            if let Some(d) = w.upgrade() {
                if d.open.borrow().acts_of.is_some() {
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
        keys.connect_key_pressed(move |_, key, _, mods| match w.upgrade() {
            Some(d) => d.key(key, mods),
            None => glib::Propagation::Proceed,
        });
        let w = Rc::downgrade(self);
        keys.connect_key_released(move |_, key, _, _| {
            if let Some(d) = w.upgrade()
                && matches!(
                    key,
                    gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter
                )
            {
                d.enter_down.set(false);
            }
            if let Some(d) = w.upgrade()
                && matches!(key, gdk::Key::Alt_L | gdk::Key::Alt_R)
                && d.open.borrow().alt_tab
                && d.drawer.is_open()
            {
                d.activate(Key::Enter, false);
            }
        });
        self.drawer.window().add_controller(keys);

        let w = Rc::downgrade(self);
        self.drawer.on_close(move |_| {
            if let Some(d) = w.upgrade() {
                d.closed();
            }
        });
        let w = Rc::downgrade(self);
        self.drawer.on_hidden(move || {
            if let Some(d) = w.upgrade() {
                d.start_linger();
            }
        });
        self.start_linger();
    }

    // ------------------------------------------------------------ messages

    pub fn handle(self: &Rc<Self>, msg: Msg) {
        match msg {
            Msg::OtherDrawerOpened => {
                self.drawer.close(Close::OtherDrawer);
            }
            Msg::Cmd(cmd, stream) => self.command(cmd, stream),
            Msg::Part(p) => self.part(p),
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
                    self.preview.apply_thumb(epoch, path, img);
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
            Msg::Ran(r) => {
                self.open.borrow_mut().busy = false;
                match r {
                    Ok(()) => {
                        self.drawer.close(Close::Asked);
                    }
                    Err(e) => {
                        let e = if e.is_empty() {
                            "it failed and said nothing".to_string()
                        } else {
                            e
                        };
                        self.notice
                            .flash(&e, NoticeTone::Error, NoticeTone::Error.lasts());
                        self.footer_hints();
                    }
                }
            }
            Msg::ShareCheck(s) => {
                let sharing = s.as_ref().is_some_and(|s| s.share == Verdict::Sharing);
                if let Some(s) = s {
                    self.data.borrow_mut().state = Some(s);
                }
                // Still sharing: the banner stops saying it is checking.
                self.open.borrow_mut().hidden = sharing;
                if self.drawer.is_open() {
                    self.render();
                }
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
                        self.drawer.set_scrim(if cfg.board.scrim {
                            bar_anchor::drawer::Scrim::Strong
                        } else {
                            bar_anchor::drawer::Scrim::Off
                        });
                        self.width.set(cfg.board.width);
                        *self.cfg.borrow_mut() = cfg;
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

    fn part(self: &Rc<Self>, p: Part) {
        let used = part_used_in(&p, self.cur_mode.get());
        {
            let mut d = self.data.borrow_mut();
            match p {
                Part::Apps(v) => d.apps = v,
                Part::Binds(v) => d.binds = v,
                Part::Yard(v) => d.yard = v,
                Part::Summary(s) => {
                    d.running = s.running();
                    d.summary = Some(s);
                }
                Part::Cards(v) => d.cards = v,
                Part::Repos(v) => d.repos = v,
                Part::Agenda(v) => d.agenda = v,
                Part::Tannoy(v) => d.tannoy = v,
                Part::Tablet(v) => d.tablet = v,
                Part::Layover(v) => d.layover = Some(v),
                Part::Files(v) => {
                    d.files_built = d.state.as_ref().and_then(|s| s.indexed_at);
                    d.files_ver = d.files_ver.wrapping_add(1);
                    d.files = Some(v);
                }
                Part::Clips(c) => d.clip_cache = Some(c),
                Part::Docs(v) => d.docs = Some(v),
                Part::Symbols(v) => {
                    d.symbols = Some(v);
                    d.symbol_rows = None;
                }
                Part::Notifs(v) => d.notifs = Some(v),
                Part::Logbook(v) => d.logbook = v.map(|b| *b),
                Part::Daemon(s) => {
                    let rebuilt =
                        s.as_ref().and_then(|s| s.indexed_at) != d.files_built && d.files.is_some();
                    let clips_changed =
                        s.as_ref().map(|x| x.clips) != d.state.as_ref().map(|x| x.clips);
                    if s.as_ref().is_some_and(|s| s.share == Verdict::Sharing) {
                        self.open.borrow_mut().hidden = true;
                    }
                    d.state = s;
                    if rebuilt {
                        d.asked.remove("files");
                    }
                    if clips_changed {
                        d.asked.remove("clips");
                    }
                }
            }
        }
        if used && self.drawer.is_open() {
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
                        self.show(mode, &query, alt_tab, None)
                    }
                    ToggleAction::Ignore => {}
                }
            }
            BoardCmd::Open { mode, query } => self.show(mode, &query, false, None),
            BoardCmd::Hide => {
                self.drawer.close(Close::Asked);
            }
            BoardCmd::Dmenu(dm) => self.show(Mode::Dmenu, "", false, Some((dm, stream))),
            BoardCmd::Quit => self.drawer.quit(&self.app),
        }
    }

    // ------------------------------------------------------------ open, close

    /// Screenshot mode: opens on `mode` with `text`, waits for the sources,
    /// saves the panel and quits.
    pub fn shoot(self: &Rc<Self>, out: PathBuf, mode: Mode, text: &str) {
        self.show(mode, "", false, None);
        let w = Rc::downgrade(self);
        let text = text.to_string();
        // The text goes in once the sources have answered, as if typed.
        glib::timeout_add_local_once(Duration::from_millis(1500), move || {
            if let Some(d) = w.upgrade() {
                d.entry.set_text(&text);
                d.entry.set_position(-1);
            }
        });
        self.drawer
            .shoot(out, Duration::from_millis(2200), self.app.clone());
    }

    fn show(
        self: &Rc<Self>,
        mode: Mode,
        text: &str,
        alt_tab: bool,
        dmenu: Option<(Dmenu, UnixStream)>,
    ) {
        if let Some(id) = self.linger.borrow_mut().take() {
            id.remove();
        }
        // A dmenu still waiting gets "nothing" before another takes its place.
        self.answer(None);
        let fresh = !self.drawer.is_open();
        if fresh {
            *self.here.borrow_mut() = sources::here();
            let mut d = self.data.borrow_mut();
            d.notifs_since.clear();
            d.asked.remove("logbook");
            d.asked.remove("docs");
            d.asked.remove("clips");
            d.transcripts.clear();
        }
        // Asked now, before anything is drawn: the last open's answer may be
        // old, and a box that just started has none. No answer is a "maybe".
        let state =
            sources::daemon_state_within(&Request::State, Duration::from_millis(SHARE_WAIT_MS));
        let share = state.as_ref().map_or(Verdict::Probe, |s| s.share);
        if state.is_some() {
            let mut d = self.data.borrow_mut();
            d.state = state;
            d.asked.insert("daemon", Instant::now());
        }
        {
            let mut o = self.open.borrow_mut();
            let cwd = if fresh { None } else { o.cwd.take() };
            *o = Open {
                base: mode,
                alt_tab,
                dmenu,
                hidden: share != Verdict::Clear,
                acts_of: None,
                busy: false,
                cwd,
            };
        }
        if fresh {
            let epoch = self.cwd_gen.get().wrapping_add(1);
            self.cwd_gen.set(epoch);
            let pid = self.here.borrow().pid;
            if pid > 0 {
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    let cwd = sources::leaf_cwd(pid);
                    let _ = tx.send_blocking(Msg::Cwd(epoch, cwd));
                });
            }
        }
        let placeholder = match &self.open.borrow().dmenu {
            Some((dm, _)) if !dm.placeholder.is_empty() => dm.placeholder.clone(),
            _ => mode.placeholder().to_string(),
        };
        self.entry.set_placeholder_text(Some(&placeholder));
        self.again.borrow_mut().reset();
        self.enter_down.set(false);
        self.clip_filter.set(ClipFilter::All);
        self.sym_group.set(SymbolGroup::All);
        *self.app_letter.borrow_mut() = None;
        *self.note_folder.borrow_mut() = None;
        self.logbook_filter.set(LogbookFilter::All);
        self.preview.reset();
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
        self.refresh_for(start_mode, false);
        let anchor = bar_anchor::anchor("waybar", BarHint::default(), true);
        self.drawer.open(anchor, |_| self.render());
        self.entry.grab_focus();
        if mode == Mode::Yard {
            self.keep_yard_fresh();
        }
        if matches!(mode, Mode::Transcripts | Mode::MarkNote | Mode::All) {
            self.keep_logbook_fresh();
        }
        if share == Verdict::Probe {
            // A share that started since the last look shows within this
            // much; until then private rows stay hidden.
            let tx = self.tx.clone();
            glib::timeout_add_local_once(
                Duration::from_secs_f64(concourse_core::share::PROBE_SECS),
                move || {
                    std::thread::spawn(move || {
                        let s = sources::daemon_state(&Request::State);
                        let _ = tx.send_blocking(Msg::ShareCheck(s));
                    });
                },
            );
        }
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

    fn closed(&self) {
        self.preview.reset();
        self.clear_thumbs();
        self.cwd_gen.set(self.cwd_gen.get().wrapping_add(1));
        self.files_gen.fetch_add(1, Ordering::AcqRel);
        self.files_inflight.borrow_mut().take();
        if let Some(id) = self.files_timer.borrow_mut().take() {
            id.remove();
        }
        self.answer(None);
        let mut o = self.open.borrow_mut();
        o.alt_tab = false;
        o.acts_of = None;
    }

    fn clear_thumbs(&self) {
        self.thumb_gen.set(self.thumb_gen.get().wrapping_add(1));
        self.thumbs.borrow_mut().clear();
        self.thumb_pending.borrow_mut().clear();
        self.preview.clear_thumbs();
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

    fn start_linger(self: &Rc<Self>) {
        let secs = self.cfg.borrow().board.linger;
        if let Some(id) = self.linger.borrow_mut().take() {
            id.remove();
        }
        if secs == 0 {
            return;
        }
        let w = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_secs(secs), move || {
            if let Some(d) = w.upgrade() {
                d.linger.borrow_mut().take();
                if !d.drawer.is_open() {
                    d.drawer.quit(&d.app);
                }
            }
        });
        *self.linger.borrow_mut() = Some(id);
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
            if d.cfg.borrow().lamps.switchyard {
                d.data.borrow_mut().asked.insert("yard", Instant::now());
                ask(&d.tx, sources::yard);
            }
            if d.data.borrow().yard.iter().any(YardTask::busy) {
                d.render();
            }
            glib::ControlFlow::Continue
        });
    }

    /// Asks only the sources required by `mode` when their last answer is old enough.
    fn refresh_for(self: &Rc<Self>, mode: Mode, startup: bool) {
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
        if startup {
            if due("daemon", 0) {
                ask(&self.tx, || vec![sources::daemon()]);
            }
            if due("apps", 300) {
                ask(&self.tx, || vec![sources::apps()]);
            }
            if due("binds", 300) {
                ask(&self.tx, || vec![sources::binds()]);
            }
            if due("repos", 120) {
                let c = cfg.clone();
                ask(&self.tx, move || vec![sources::repos(&c)]);
            }
            return;
        }
        if matches!(mode, Mode::Calc | Mode::Run | Mode::Dmenu) {
            return;
        }
        if due("daemon", 1) {
            ask(&self.tx, || vec![sources::daemon()]);
        }
        if matches!(mode, Mode::All | Mode::Apps) && due("apps", 300) {
            ask(&self.tx, || vec![sources::apps()]);
        }
        if mode == Mode::All && due("binds", 300) {
            ask(&self.tx, || vec![sources::binds()]);
        }
        if matches!(mode, Mode::All | Mode::Files) && due("repos", 120) {
            let c = cfg.clone();
            ask(&self.tx, move || vec![sources::repos(&c)]);
        }
        let l = &cfg.lamps;
        if l.switchyard && matches!(mode, Mode::All | Mode::Yard | Mode::Power) && due("yard", 2) {
            ask(&self.tx, sources::yard);
        }
        if l.waybill && matches!(mode, Mode::All | Mode::Add) && due("cards", 2) {
            ask(&self.tx, || sources::cards().into_iter().collect());
        }
        if l.timetable
            && matches!(mode, Mode::All | Mode::Transcripts | Mode::MarkNote)
            && due("agenda", 120)
        {
            ask(&self.tx, || sources::agenda().into_iter().collect());
        }
        if l.tannoy && mode == Mode::All && due("tannoy", 2) {
            ask(&self.tx, || vec![sources::tannoy()]);
        }
        if l.tablet && mode == Mode::All && due("tablet", 5) {
            ask(&self.tx, || vec![sources::tablet()]);
        }
        if l.layover && matches!(mode, Mode::All | Mode::Power) && due("layover", 5) {
            ask(&self.tx, || vec![sources::layover()]);
        }
        if l.logbook
            && matches!(mode, Mode::All | Mode::Transcripts | Mode::MarkNote)
            && due("logbook", 2)
        {
            ask(&self.tx, || vec![sources::logbook()]);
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
            if d.cfg.borrow().lamps.logbook {
                if ticks.is_multiple_of(3) {
                    ask(&d.tx, || vec![sources::logbook()]);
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
        if mode != self.cur_mode.get() {
            self.refresh_for(mode, false);
        }
        let cfg = self.cfg.borrow().clone();
        match mode {
            Mode::Files | Mode::All => {
                let missing = self.data.borrow().files.is_none();
                let stale = !self.data.borrow().asked.contains_key("files");
                if mode == Mode::Files || text.chars().count() >= 3 {
                    if missing || stale {
                        self.data.borrow_mut().asked.insert("files", Instant::now());
                        ask(&self.tx, || vec![sources::files()]);
                    }
                    if mode == Mode::Files && !self.data.borrow().asked.contains_key("reindex") {
                        self.data
                            .borrow_mut()
                            .asked
                            .insert("reindex", Instant::now());
                        let fresh = cfg.files.fresh;
                        std::thread::spawn(move || {
                            let _ = sources::daemon_state(&Request::Reindex { fresh });
                        });
                    }
                }
                if mode == Mode::All && text.chars().count() >= 2 && self.first_ask("docs") {
                    let c = cfg.clone();
                    ask(&self.tx, move || vec![sources::docs(&c)]);
                }
            }
            Mode::Clip if self.first_ask("clips") => {
                let (force, prev_mtime) = {
                    let d = self.data.borrow();
                    (
                        d.clip_cache.is_none(),
                        d.clip_cache.as_ref().and_then(|c| c.mtime),
                    )
                };
                ask(&self.tx, move || {
                    sources::clips_if_changed(prev_mtime, force)
                        .into_iter()
                        .collect()
                });
            }
            Mode::Symbols if self.first_ask("symbols") => {
                ask(&self.tx, || vec![sources::symbols(crate::emoji::load())]);
            }
            Mode::Notes | Mode::Capture if self.first_ask("docs") => {
                let c = cfg.clone();
                ask(&self.tx, move || vec![sources::docs(&c)]);
            }
            Mode::Notifs => {
                let since = NotifQuery::parse(text).since.unwrap_or_else(|| "1w".into());
                if self.data.borrow().notifs_since != since {
                    self.data.borrow_mut().notifs_since = since.clone();
                    ask(&self.tx, move || vec![sources::notifs(&since)]);
                }
            }
            Mode::Transcripts | Mode::MarkNote if self.first_ask("logbook") => {
                ask(&self.tx, || vec![sources::logbook()]);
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
        move |it: &Item| h.score(&it.id, now, hour, time::hour)
    }

    /// The rows for what is typed.
    fn rows(self: &Rc<Self>) -> (Vec<Item>, Mode) {
        if let Some(it) = self.open.borrow().acts_of.clone() {
            let rows = it
                .acts
                .iter()
                .map(|a| {
                    Item::new(it.id.clone(), it.source, rows::capitalize(&a.label))
                        .sub(a.key.label())
                        .text_icon("›", Tone::Frost)
                        .act(&a.label, Key::Enter, a.action.clone())
                })
                .collect();
            return (rows, Mode::All);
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
            let syms = self.data.borrow().symbols.clone();
            let grp = self.sym_group.get();
            let out = match syms {
                Some(syms) => {
                    let all = self.symbol_rows(syms.clone(), &ctx);
                    let visible: Vec<usize> = syms
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| grp == SymbolGroup::All || s.group() == grp)
                        .map(|(i, _)| i)
                        .collect();
                    let take_n = max.max(64);
                    let chosen: Vec<usize> = if q.text.is_empty() {
                        visible.into_iter().take(take_n).collect()
                    } else {
                        matcher::rank_indices(&all, &visible, &q.text, |_| 0.0)
                            .into_iter()
                            .take(take_n)
                            .collect()
                    };
                    *self.shown_symbols.borrow_mut() =
                        chosen.iter().map(|&i| syms[i].clone()).collect();
                    chosen.into_iter().map(|i| all[i].clone()).collect()
                }
                None => {
                    self.shown_symbols.borrow_mut().clear();
                    vec![say("Loading symbols…", "")]
                }
            };
            return (out, q.mode);
        }
        self.shown_symbols.borrow_mut().clear();
        self.shown_doc_hits.borrow_mut().clear();
        *self.cur_capture.borrow_mut() = None;
        if q.mode == Mode::Transcripts {
            let words: Vec<String> = q.text.split_whitespace().map(str::to_lowercase).collect();
            let lb = self.data.borrow().logbook.clone();
            let agenda = self.data.borrow().agenda.clone();
            let out = match lb {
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
                    // Then search transcript lines.
                    let mut hits = vec![];
                    for r in &st.recordings {
                        if !filter.matches_rec(r) {
                            continue;
                        }
                        let Some(p) = r.transcript_path.clone() else {
                            continue;
                        };
                        let text = self.transcript(&p);
                        for (n, line) in lamps::transcript_hits(&text, &words, 5) {
                            hits.push((r.clone(), n, line));
                        }
                        if hits.len() + out.len() >= max {
                            break;
                        }
                    }
                    out.extend(rows::transcripts(&hits, &agenda));
                    out.truncate(max);
                    if out.is_empty() {
                        vec![say("No meetings or transcript lines match", "")]
                    } else {
                        out
                    }
                }
            };
            return (out, q.mode);
        }
        let d = self.data.borrow();
        let ranked = |items: Vec<Item>, text: &str, seen: bool| -> Vec<Item> {
            let s = self.seen(now);
            let order = matcher::rank(&items, text, |it| if seen { s(it) } else { 0.0 });
            let mut v: Vec<Option<Item>> = items.into_iter().map(Some).collect();
            order
                .into_iter()
                .take(max)
                .filter_map(|i| v[i].take())
                .collect()
        };
        let out = match q.mode {
            Mode::All => {
                if let Some(at) = &q.at {
                    ranked(rows::yard_tasks(&d.yard, Some(at), &ctx), &q.text, true)
                } else {
                    let mut pool = vec![];
                    pool.extend(d.apps.iter().cloned());
                    pool.extend(d.binds.iter().cloned());
                    if cfg.lamps.switchyard {
                        pool.extend(rows::yard_tasks(&d.yard, None, &ctx));
                    }
                    if cfg.lamps.waybill {
                        let open: Vec<Card> =
                            d.cards.iter().filter(|c| c.open()).cloned().collect();
                        pool.extend(rows::cards(&open));
                    }
                    let open_cards: Vec<Card> =
                        d.cards.iter().filter(|c| c.open()).cloned().collect();
                    pool.extend(rows::repos(&d.repos, &d.yard, &open_cards, &cfg));
                    if let Some(docs) = &d.docs
                        && !q.text.is_empty()
                    {
                        pool.extend(rows::doc_mixed(docs, &cfg, now));
                    }
                    pool.extend(rows::verbs(&self.verbs(&d, &cfg, now), &ctx));
                    pool.extend(power::items(&self.power(&d, &cfg)));
                    if !q.text.is_empty() {
                        pool.extend(rows::windows(&here.windows, &ctx).into_iter().map(|mut w| {
                            w.section = None;
                            w
                        }));
                    }
                    if q.text.trim().is_empty() {
                        // The empty box: what you pick at this time of day,
                        // and what is red.
                        let s = self.seen(now);
                        let mut scored: Vec<(f64, Item)> = pool
                            .into_iter()
                            .map(|it| (s(&it) + it.boost, it))
                            .filter(|(sc, _)| *sc > 0.05)
                            .collect();
                        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
                        let mut out: Vec<Item> = scored
                            .into_iter()
                            .take(8)
                            .map(|(_, it)| it.section("Recent"))
                            .collect();
                        if !d.apps.is_empty() {
                            out.push(rows::all_apps_row(d.apps.len()));
                        }
                        out
                    } else {
                        let mut out = vec![];
                        if calc::looks_like_math(&q.text)
                            && let Some(c) = rows::calc(&q.text)
                        {
                            out.push(c);
                        }
                        out.extend(ranked(pool, &q.text, true));
                        if q.text.chars().count() >= 3 && d.files.is_some() {
                            // Search runs off-thread once typing pauses.
                            let hits = self.mixed_files.borrow();
                            if hits.0 == d.files_ver && hits.1 == q.text {
                                out.extend(hits.2.iter().cloned());
                            } else {
                                drop(hits);
                                self.search_files_later(q.text.clone());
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
                let mut all = rows::all_apps(&d.apps);
                if let Some(l) = letter {
                    all.retain(|a| a.section.as_deref() == Some(l.as_str()));
                }
                all
            }
            Mode::Apps => ranked(d.apps.clone(), &q.text, true),
            Mode::Files => match &d.files {
                Some(index) if !index.is_empty() => {
                    let cached = self.files_result.borrow();
                    if cached.0 == d.files_ver && cached.1 == q.text && cached.2 == max {
                        cached.3.clone()
                    } else {
                        let fallback = if cached.0 == d.files_ver && !cached.3.is_empty() {
                            cached.3.clone()
                        } else {
                            vec![say("Searching files…", "")]
                        };
                        drop(cached);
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
                    "concourse reindex builds it (the daemon also does every few minutes)",
                )],
                None => vec![say("Reading the file index…", "")],
            },
            Mode::Clip => match &d.clip_cache {
                None => {
                    self.clip_entries.borrow_mut().clear();
                    vec![say("Loading clipboard history…", "")]
                }
                Some(cache) => {
                    let clip_dir = paths::clip_dir();
                    let entries: Vec<ClipEntry> = cache
                        .entries
                        .iter()
                        .filter(|e| e.expires.is_none_or(|t| t > now))
                        .cloned()
                        .collect();
                    let filter = self.clip_filter.get();
                    if entries.is_empty() {
                        self.clip_entries.borrow_mut().clear();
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
                    } else {
                        *self.clip_entries.borrow_mut() = entries.clone();
                        let filtered: Vec<ClipEntry> = entries
                            .iter()
                            .filter(|e| filter.matches(e))
                            .cloned()
                            .collect();
                        if filtered.is_empty() {
                            vec![say(
                                "No entries match this filter",
                                "Pick All or clear the filter pill above",
                            )]
                        } else {
                            let items = rows::clips(&filtered, &clip_dir, &ctx);
                            if q.text.is_empty() {
                                let mut v = items;
                                v.sort_by(|a, b| b.boost.total_cmp(&a.boost));
                                v.truncate(max);
                                v
                            } else {
                                // Search cached 64 KB excerpts without touching disk.
                                let mut v = items;
                                for (it, e) in v.iter_mut().zip(&filtered) {
                                    if e.kind == Kind::Text
                                        && let Some(t) = cache.excerpts.get(&e.hash)
                                    {
                                        it.hay = format!("{} {}", it.hay, t);
                                    }
                                }
                                ranked(v, &q.text, false)
                            }
                        }
                    }
                }
            },
            Mode::Windows => {
                if self.open.borrow().alt_tab || !q.text.is_empty() {
                    let v: Vec<Item> = here
                        .windows
                        .iter()
                        .flat_map(|c| rows::windows(std::slice::from_ref(c), &ctx))
                        .map(|mut w| {
                            w.section = None;
                            w
                        })
                        .collect();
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
                    } else if d.summary.is_none() {
                        ("Asking Switchyard…", "")
                    } else {
                        ("No tasks", "Switchyard has no tasks here")
                    };
                    vec![say(title, sub)]
                } else {
                    let s = yard::screen(&d.yard, d.summary.as_ref(), &ctx);
                    *self.yard_head.borrow_mut() = (s.asides, s.places);
                    s.items
                }
            }
            Mode::Yard => ranked(rows::yard_tasks(&d.yard, None, &ctx), &q.text, true),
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
                    let mut p: Vec<String> =
                        d.cards.iter().filter_map(|c| c.project.clone()).collect();
                    p.sort();
                    p.dedup();
                    p
                };
                let inferred = rows::project_for(self.open.borrow().cwd.as_deref(), &projects);
                rows::new_task(&q.text, inferred.as_deref(), &d.cards)
            }
            Mode::Calc => match rows::calc(&q.text) {
                Some(c) => vec![c],
                None => vec![say("Type a sum", "2^10, 15% of 80, sqrt(2), 0xff + 1")],
            },
            Mode::Run => rows::run_line(&q.text),
            Mode::Symbols | Mode::Transcripts => vec![],
            Mode::Dmenu => {
                let lines = self
                    .open
                    .borrow()
                    .dmenu
                    .as_ref()
                    .map(|(dm, _)| dm.lines.clone())
                    .unwrap_or_default();
                let items = rows::lines(&lines);
                if q.text.is_empty() {
                    items
                } else {
                    let order = matcher::rank(&items, &q.text, |_| 0.0);
                    order.into_iter().map(|i| items[i].clone()).collect()
                }
            }
        };
        (out, q.mode)
    }

    fn submit_file_search(&self, spec: FileJobSpec) {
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
                while let Ok(mut job) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        job = newer;
                    }
                    if job.epoch != latest.load(Ordering::Acquire) {
                        continue;
                    }
                    let order = files::search(&job.index, &job.text, job.now, &job.work, job.limit);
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
        if let Some(tx) = slot.as_ref() {
            let _ = tx.send(FileJob {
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
            });
        }
    }

    fn search_files_later(self: &Rc<Self>, text: String) {
        if let Some(id) = self.files_timer.borrow_mut().take() {
            id.remove();
        }
        let w = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(120), move || {
            let Some(d) = w.upgrade() else { return };
            d.files_timer.borrow_mut().take();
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

    fn symbol_rows(&self, syms: Arc<Vec<Symbol>>, ctx: &Ctx) -> Rc<Vec<Item>> {
        if let Some(r) = self.data.borrow().symbol_rows.clone() {
            return r;
        }
        let order: Vec<usize> = (0..syms.len()).collect();
        let r = Rc::new(rows::symbols(&syms, &order, ctx));
        self.data.borrow_mut().symbol_rows = Some(r.clone());
        r
    }

    fn transcript(&self, path: &str) -> Rc<String> {
        if let Some(t) = self.data.borrow().transcripts.get(path) {
            return t.clone();
        }
        let t = Rc::new(std::fs::read_to_string(path).unwrap_or_default());
        self.data
            .borrow_mut()
            .transcripts
            .insert(path.to_string(), t.clone());
        t
    }

    /// How the rows on show are drawn.
    fn view(&self) -> View {
        let o = self.open.borrow();
        match o.base {
            Mode::Power if o.acts_of.is_none() => self.cfg.borrow().screens.power.view,
            Mode::Yard if o.acts_of.is_none() => View::Tiles,
            _ => View::List,
        }
    }

    fn power<'a>(&self, d: &'a Data, cfg: &Config) -> power::Power<'a> {
        power::Power {
            layover: d.layover.unwrap_or_else(|| {
                if cfg.lamps.layover && paths::have_program("layover") {
                    power::Layover::Asked
                } else {
                    power::Layover::Away
                }
            }),
            running: &d.running,
        }
    }

    fn verbs<'a>(&self, d: &'a Data, cfg: &Config, now: f64) -> Verbs<'a> {
        let vpn = d.tablet.as_ref().and_then(|t| {
            let p = t
                .profiles
                .iter()
                .find(|p| p.default)
                .or(t.profiles.first())?;
            Some((
                p.name.as_str(),
                p.phase == "up" || p.phase == "held" || p.phase == "connected",
            ))
        });
        let have = |n: &str| paths::have_program(n);
        Verbs {
            next_event: lamps::next_event(&d.agenda, now),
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
        let (mut items, mode) = self.rows();
        let hidden = self.open.borrow().hidden;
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
                    _ => "··",
                };
                it.icon = Icon::Text(glyph.into(), if is_live { Tone::Stop } else { Tone::Dim });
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
                        _ => "Private".into(),
                    });
                }
            }
        }
        let n = items.len();
        if self.selected.get() >= n {
            self.selected.set(n.saturating_sub(1));
        }
        // The mode chip.
        let base = self.open.borrow().base;
        let in_acts = self.open.borrow().acts_of.is_some();
        let alt_tab = self.open.borrow().alt_tab;
        let parsed_q = query::parse(&self.entry.text(), base);
        self.cur_mode.set(mode);
        *self.cur_query.borrow_mut() = parsed_q.text;
        let chip = if in_acts {
            Some("ACTIONS".to_string())
        } else if mode != Mode::All && !(mode == Mode::Dmenu) {
            Some(mode.name().to_uppercase())
        } else {
            None
        };
        self.chip.set_visible(chip.is_some());
        self.chip.set_text(chip.as_deref().unwrap_or(""));
        for cls in ["go", "stop", "caution"] {
            self.chip.remove_css_class(cls);
        }
        match mode {
            Mode::Capture => self.chip.add_css_class("go"),
            Mode::Transcripts | Mode::MarkNote => self.chip.add_css_class("stop"),
            _ => {}
        }
        self.count_label.set_text(&match n {
            0 => String::new(),
            1 => "1 item".to_string(),
            k => format!("{k} shown"),
        });
        if mode != base && mode != Mode::All {
            self.entry.set_placeholder_text(Some(mode.placeholder()));
        }
        let show_rail = !in_acts && !alt_tab && mode != Mode::Dmenu;
        self.rail.set_visible(show_rail);
        if show_rail {
            self.render_rail(mode);
        }
        self.render_subbar(mode, in_acts || alt_tab);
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
                "The screen is shared: clipboard, windows, notifications, notes and transcripts are blurred",
            ),
            (true, _, _) => Some(
                "Checking for a screen share: clipboard, windows, notifications, notes and transcripts are blurred",
            ),
            _ => None,
        };
        self.banner.set_visible(banner.is_some());
        self.banner.set_text(banner.unwrap_or(""));
        // The cards over the empty box.
        let empty_all = mode == Mode::All
            && !in_acts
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
            );
        self.preview.widget().set_visible(show_preview);
        // Tiles need no box to type in: what is typed shows over them. The
        // Switchyard screen keeps it, with its chip, over the machines.
        self.top
            .set_visible(!tiled || self.open.borrow().base == Mode::Yard);
        if tiled {
            // Nor is anything on them private, so nothing is blurred.
            self.banner.set_visible(false);
            self.render_tiles(items);
            return;
        }
        *self.tiles.borrow_mut() = None;

        clear(&self.list);
        let widgets = if !in_acts
            && mode == Mode::Symbols
            && !self.shown_symbols.borrow().is_empty()
        {
            let w = Rc::downgrade(self);
            grid::symbols_grid(&items, &self.list, move |i, presses| {
                if let Some(d) = w.upgrade() {
                    if presses > 1 {
                        d.click(i, Key::Enter, presses);
                    } else {
                        d.select(i);
                    }
                }
            })
        } else if !in_acts && mode == Mode::Apps && !items.is_empty() {
            let w = Rc::downgrade(self);
            grid::apps_grid(
                &items,
                &self.list,
                |ic| self.icon(ic),
                move |i, ctrl, presses| {
                    if let Some(d) = w.upgrade() {
                        d.click(i, if ctrl { Key::CtrlEnter } else { Key::Enter }, presses);
                    }
                },
            )
        } else {
            let q = self.cur_query.borrow().clone();
            let mut highlighter = (!q.is_empty()).then(|| matcher::Highlighter::new(&q));
            let accent_hex = if highlighter.is_some() {
                let (ar, ag, ab) = bar_anchor::look::Ink::of(&self.list).accent;
                format!(
                    "#{:02x}{:02x}{:02x}",
                    (ar * 255.0).round() as u8,
                    (ag * 255.0).round() as u8,
                    (ab * 255.0).round() as u8
                )
            } else {
                String::new()
            };
            let mut idx_buf = Vec::new();
            let mut ws = vec![];
            let mut section: Option<String> = None;
            for (i, it) in items.iter().enumerate() {
                if it.section != section {
                    if let Some(s) = &it.section {
                        let l = label(&s.to_uppercase(), &["section", "group"]);
                        self.list.append(&l);
                    }
                    section = it.section.clone();
                }
                let row = self.row(it, i, highlighter.as_mut(), &mut idx_buf, &accent_hex);
                self.list.append(&row);
                ws.push(row);
            }
            if items.is_empty() {
                let l = label(
                    if mode == Mode::All && self.entry.text().is_empty() {
                        "Type to search apps, binds, tasks, notes and files. ; notes  ++ capture  ? logbook  : clip  / files"
                    } else {
                        "Nothing matches"
                    },
                    &["empty", "dim"],
                );
                l.set_wrap(true);
                self.list.append(&l);
            }
            ws
        };
        *self.row_widgets.borrow_mut() = widgets;
        *self.shown.borrow_mut() = items;
        self.mark_selected();
        self.update_preview();
        self.footer_hints();
    }

    fn render_rail(self: &Rc<Self>, active: Mode) {
        clear(&self.rail);
        let yard_failed = self.data.borrow().yard.iter().any(YardTask::failed);
        let lb_live = self
            .data
            .borrow()
            .logbook
            .as_ref()
            .is_some_and(|s| s.meeting.is_some() || s.screen.is_some());
        const TABS: [(Mode, &str, &str); 9] = [
            (Mode::All, "All", ""),
            (Mode::Power, "Power", ""),
            (Mode::Clip, "Clip", ":"),
            (Mode::Files, "Files", "/"),
            (Mode::Notes, "Notes", ";"),
            (Mode::Transcripts, "Logbook", "?"),
            (Mode::Windows, "Win", "$"),
            (Mode::Symbols, "Sym", "."),
            (Mode::Yard, "Yard", "#"),
        ];
        for (m, name, pfx) in TABS {
            let btn = gtk::Button::new();
            btn.set_focusable(false);
            btn.set_focus_on_click(false);
            btn.add_css_class("rtab");
            if m == active
                || (m == Mode::Notes && active == Mode::Capture)
                || (m == Mode::Transcripts && active == Mode::MarkNote)
            {
                btn.add_css_class("active");
            }
            let inner = gtk::Box::new(gtk::Orientation::Horizontal, 5);
            if (m == Mode::Yard && yard_failed) || (m == Mode::Transcripts && lb_live) {
                inner.append(&label("●", &["ralert"]));
            }
            inner.append(&label(name, &[]));
            if !pfx.is_empty() {
                inner.append(&label(pfx, &["rpfx"]));
            }
            btn.set_child(Some(&inner));
            let w = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(d) = w.upgrade() {
                    d.enter(m);
                }
            });
            self.rail.append(&btn);
        }
    }

    fn render_subbar(self: &Rc<Self>, mode: Mode, hide: bool) {
        clear(&self.subbar);
        if hide {
            self.subbar.set_visible(false);
            return;
        }
        match mode {
            Mode::Clip => {
                let entries = self.clip_entries.borrow();
                let n_all = entries.len();
                let n_img = entries
                    .iter()
                    .filter(|e| ClipFilter::Images.matches(e))
                    .count();
                let n_lnk = entries
                    .iter()
                    .filter(|e| ClipFilter::Links.matches(e))
                    .count();
                let n_pin = entries
                    .iter()
                    .filter(|e| ClipFilter::Pinned.matches(e))
                    .count();
                drop(entries);
                let cur = self.clip_filter.get();
                for (f, lbl) in [
                    (ClipFilter::All, format!("All ({n_all})")),
                    (ClipFilter::Images, format!("Images ({n_img})")),
                    (ClipFilter::Links, format!("Links ({n_lnk})")),
                    (ClipFilter::Pinned, format!("Pinned ({n_pin})")),
                ] {
                    let b = gtk::Button::with_label(&lbl);
                    b.set_focusable(false);
                    b.set_focus_on_click(false);
                    b.add_css_class("pill");
                    if f == cur {
                        b.add_css_class("active");
                    }
                    let w = Rc::downgrade(self);
                    b.connect_clicked(move |_| {
                        if let Some(d) = w.upgrade() {
                            d.clip_filter.set(f);
                            d.selected.set(0);
                            d.render();
                        }
                    });
                    self.subbar.append(&b);
                }
                self.subbar.set_visible(true);
            }
            Mode::Symbols => {
                let cur = self.sym_group.get();
                for g in SymbolGroup::ALL {
                    let b = gtk::Button::with_label(g.label());
                    b.set_focusable(false);
                    b.set_focus_on_click(false);
                    b.add_css_class("pill");
                    if g == cur {
                        b.add_css_class("active");
                    }
                    let w = Rc::downgrade(self);
                    b.connect_clicked(move |_| {
                        if let Some(d) = w.upgrade() {
                            d.sym_group.set(g);
                            d.selected.set(0);
                            d.render();
                        }
                    });
                    self.subbar.append(&b);
                }
                self.subbar.set_visible(true);
            }
            Mode::Notes => {
                if self.open.borrow().hidden && self.cfg.borrow().notes.private {
                    self.subbar.set_visible(false);
                    return;
                }
                let docs = self.data.borrow().docs.clone();
                let cur = self.note_folder.borrow().clone();
                let total = docs.as_ref().map_or(0, |v| v.len());
                let all_btn = gtk::Button::with_label(&format!("All ({total})"));
                all_btn.set_focusable(false);
                all_btn.set_focus_on_click(false);
                all_btn.add_css_class("pill");
                if cur.is_none() {
                    all_btn.add_css_class("active");
                }
                let w = Rc::downgrade(self);
                all_btn.connect_clicked(move |_| {
                    if let Some(d) = w.upgrade() {
                        *d.note_folder.borrow_mut() = None;
                        d.selected.set(0);
                        d.render();
                    }
                });
                self.subbar.append(&all_btn);
                if let Some(docs) = docs {
                    for (folder, count) in docs::folders(&docs).into_iter().take(6) {
                        let b = gtk::Button::with_label(&format!("{folder} ({count})"));
                        b.set_focusable(false);
                        b.set_focus_on_click(false);
                        b.add_css_class("pill");
                        if cur.as_deref() == Some(folder.as_str()) {
                            b.add_css_class("active");
                        }
                        let w = Rc::downgrade(self);
                        let fc = folder.clone();
                        b.connect_clicked(move |_| {
                            if let Some(d) = w.upgrade() {
                                *d.note_folder.borrow_mut() = Some(fc.clone());
                                d.selected.set(0);
                                d.render();
                            }
                        });
                        self.subbar.append(&b);
                    }
                }
                self.subbar.set_visible(true);
            }
            Mode::Transcripts => {
                let lb = self.data.borrow().logbook.clone();
                let cur = self.logbook_filter.get();
                for f in LogbookFilter::ALL {
                    let count = lb.as_ref().map_or(0, |st| {
                        let live = usize::from(
                            st.meeting.is_some()
                                && matches!(f, LogbookFilter::All | LogbookFilter::Live)
                                || (f == LogbookFilter::Marks
                                    && st.meeting.as_ref().is_some_and(|m| !m.marks.is_empty())),
                        );
                        live + st.recordings.iter().filter(|r| f.matches_rec(r)).count()
                    });
                    let b = gtk::Button::with_label(&format!("{} ({count})", f.label()));
                    b.set_focusable(false);
                    b.set_focus_on_click(false);
                    b.add_css_class("pill");
                    if f == cur {
                        b.add_css_class("active");
                    }
                    let w = Rc::downgrade(self);
                    b.connect_clicked(move |_| {
                        if let Some(d) = w.upgrade() {
                            d.logbook_filter.set(f);
                            d.selected.set(0);
                            d.render();
                        }
                    });
                    self.subbar.append(&b);
                }
                self.subbar.set_visible(true);
            }
            Mode::Apps if self.entry.text().is_empty() => {
                let mut letters: Vec<String> = rows::all_apps(&self.data.borrow().apps)
                    .into_iter()
                    .filter_map(|a| a.section)
                    .collect();
                letters.sort();
                letters.dedup();
                let cur = self.app_letter.borrow().clone();
                let all_btn = gtk::Button::with_label("All");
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
                        *d.app_letter.borrow_mut() = None;
                        d.selected.set(0);
                        d.render();
                    }
                });
                self.subbar.append(&all_btn);
                for l in letters {
                    let b = gtk::Button::with_label(&l);
                    b.set_focusable(false);
                    b.set_focus_on_click(false);
                    b.add_css_class("pill");
                    b.add_css_class("az");
                    if cur.as_deref() == Some(l.as_str()) {
                        b.add_css_class("active");
                    }
                    let w = Rc::downgrade(self);
                    let lc = l.clone();
                    b.connect_clicked(move |_| {
                        if let Some(d) = w.upgrade() {
                            *d.app_letter.borrow_mut() = Some(lc.clone());
                            d.selected.set(0);
                            d.render();
                        }
                    });
                    self.subbar.append(&b);
                }
                self.subbar.set_visible(true);
            }
            _ => self.subbar.set_visible(false),
        }
    }

    fn update_preview(self: &Rc<Self>) {
        if !self.preview.widget().is_visible() {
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
                d.activate(k, false);
            }
        };
        if mode == Mode::Symbols {
            let syms = self.shown_symbols.borrow();
            if let (Some(sym), Some(it)) = (syms.get(sel), item.as_ref()) {
                grid::symbol_inspector(self.preview.widget(), sym, it, on_act);
                return;
            }
        }
        let data = self.data.borrow();
        let clips = self.clip_entries.borrow();
        let clip_entry = item
            .as_ref()
            .and_then(|it| it.id.strip_prefix("clip:"))
            .and_then(|h| clips.iter().find(|e| e.hash == h));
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
                    .cards
                    .iter()
                    .filter(|c| c.open() && c.project.as_deref() == Some(r.name.as_str()))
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
        } else {
            None
        };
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
        let recording_marks = recording
            .map(|r| lamps::read_meeting_marks(&PathBuf::from(&r.path)))
            .unwrap_or_default();
        let hidden = self.open.borrow().hidden;
        let recording_brief = (!hidden)
            .then(|| recording.and_then(|r| r.brief_path.as_deref()))
            .flatten()
            .and_then(|p| std::fs::read_to_string(p).ok());
        let recording_transcript = (!hidden)
            .then(|| recording.and_then(|r| r.transcript_path.as_deref()))
            .flatten()
            .and_then(|p| std::fs::read_to_string(p).ok());
        let empty_home = mode == Mode::All
            && self.open.borrow().acts_of.is_none()
            && self.entry.text().trim().is_empty()
            && self.open.borrow().base == Mode::All;
        let ctx = PreviewCtx {
            item: item.as_ref(),
            hidden,
            empty_home,
            now: time::now(),
            query: &cur_query,
            clip_entry,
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
            capture_plan: capture_plan.as_ref(),
            logbook_status: data.logbook.as_ref(),
            recording,
            recording_title: recording_title.as_deref(),
            recording_brief: recording_brief.as_deref(),
            recording_marks: &recording_marks,
            recording_transcript: recording_transcript.as_deref(),
            is_live_recording,
            workspace: self.here.borrow().workspace,
        };
        let w2 = Rc::downgrade(self);
        let on_mode = move |m: Mode| {
            if let Some(d) = w2.upgrade() {
                d.enter(m);
            }
        };
        let w3 = Rc::downgrade(self);
        let on_redraw = move || {
            if let Some(d) = w3.upgrade() {
                d.update_preview();
            }
        };
        self.preview.show(ctx, on_act, on_mode, on_redraw);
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
        let built = self.tiles.borrow().is_some();
        let head = (self.open.borrow().base == Mode::Yard).then(|| self.yard_head.borrow().clone());
        if !built || *self.shown.borrow() != items || *self.built_head.borrow() != head {
            if built {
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
            bar_anchor::widgets::clear(&self.list);
            let w = Rc::downgrade(self);
            let shape = head
                .as_ref()
                .map(|(asides, places)| Head { asides, places });
            let view = TileView::new(&items, &self.list, shape, move |i, presses| {
                if let Some(d) = w.upgrade() {
                    d.click(i, Key::Enter, presses);
                }
            });
            *self.row_widgets.borrow_mut() = view.tiles.clone();
            *self.tiles.borrow_mut() = Some(view);
            *self.shown.borrow_mut() = items;
            *self.built_head.borrow_mut() = head;
        }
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
                            Some((i, warn.clone()))
                        }
                        _ => None,
                    })
                })
            });
        let yard_screen = self.open.borrow().base == Mode::Yard;
        let (note, note_tone) = match &waiting {
            Some((_, warn)) => (warn.clone(), Tone::Stop),
            None if yard_screen => yard::note(&self.data.borrow().yard),
            None => match power::busy(&self.data.borrow().running) {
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
        bar_anchor::widgets::clear(&self.cards);
        self.cards.set_visible(false);
        if !show {
            return;
        }
        let now = time::now();
        let d = self.data.borrow();
        let hidden = self.open.borrow().hidden;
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
            tiles.push((
                "TIMETABLE".into(),
                title,
                format!("{when} · F1 joins"),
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
        }
        self.cards.set_visible(!tiles.is_empty());
    }

    fn card(self: &Rc<Self>, which: &str) {
        let prog = |n: &str| paths::program(n).display().to_string();
        let action = match which {
            "TIMETABLE" => Action::Run {
                argv: vec![prog("timetable"), "join".into()],
                dir: None,
            },
            "SWITCHYARD" => Action::spawn(&[prog("yard"), "toggle".into(), "--center".into()]),
            "TANNOY" => Action::spawn(&[prog("tannoy"), "play-pause".into()]),
            "LOGBOOK" => Action::Mode(Mode::Transcripts),
            _ => return,
        };
        let it = Item::new(format!("card:{which}"), Source::Verb, which);
        self.run(&it, action);
    }

    fn function_key(self: &Rc<Self>, n: usize) {
        let heads: Vec<String> = {
            let mut v = vec![];
            let mut c = self.cards.first_child();
            while let Some(w) = c {
                if let Some(first) = w
                    .first_child()
                    .and_then(|f| f.downcast::<gtk::Label>().ok())
                {
                    v.push(first.text().to_string());
                }
                c = w.next_sibling();
            }
            v
        };
        // F1 is the meeting, F2 Switchyard, F3 Tannoy and F4 Logbook.
        let want = ["TIMETABLE", "SWITCHYARD", "TANNOY", "LOGBOOK"][n];
        if self.cards.is_visible() && heads.iter().any(|h| h == want) {
            self.card(want);
        }
    }

    fn row(
        self: &Rc<Self>,
        it: &Item,
        i: usize,
        highlighter: Option<&mut matcher::Highlighter>,
        idx_buf: &mut Vec<usize>,
        accent_hex: &str,
    ) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("row");
        row.add_css_class("item");
        row.append(&self.icon(&it.icon));
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        // Blurred text can be read back, so what is blurred is a decoy.
        let veiled = it.private && self.open.borrow().hidden;
        let (title, sub) = if veiled {
            text.add_css_class("veiled");
            let (title, sub) = concourse_core::share::decoy(i);
            (title.to_string(), sub.to_string())
        } else {
            (it.title.clone(), it.sub.clone())
        };
        let shown_title = concourse_core::text::one_line(&title, 200);
        let title_lbl = label("", &["name"]);
        if !veiled
            && let Some(hl) = highlighter
            && {
                hl.indices(&shown_title, idx_buf);
                !idx_buf.is_empty()
            }
        {
            title_lbl.set_markup(&highlight_markup(&shown_title, idx_buf, accent_hex));
        } else {
            title_lbl.set_text(&shown_title);
        }
        title_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&title_lbl);
        if !sub.is_empty() {
            let sub = label(&concourse_core::text::one_line(&sub, 200), &["sub"]);
            sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.append(&sub);
        }
        row.append(&text);
        if !it.keys.is_empty() {
            let keys = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            keys.set_valign(gtk::Align::Center);
            for k in &it.keys {
                keys.append(&key_badge(k));
            }
            row.append(&keys);
        }
        if let Some(t) = it.lamp {
            let l = label("●", &["lamp", t.class()]);
            l.set_valign(gtk::Align::Center);
            row.append(&l);
        }
        let mixed = self.cur_mode.get() == Mode::All;
        if mixed && it.source != Source::Line {
            let tag = label(
                &it.source.tag().to_uppercase(),
                &["tag", it.source.pill_tone().class()],
            );
            tag.set_valign(gtk::Align::Center);
            row.append(&tag);
        } else if !veiled && !it.meta.is_empty() {
            let mut classes = vec!["meta"];
            if let Some(t) = it.meta_tone {
                classes.push(t.class());
            }
            let m = label(&it.meta, &classes);
            m.set_valign(gtk::Align::Center);
            row.append(&m);
        } else if veiled && it.id.starts_with("live:") && !it.meta.is_empty() {
            let m = label(&it.meta, &["meta", "stop"]);
            m.set_valign(gtk::Align::Center);
            row.append(&m);
        }
        let click = gtk::GestureClick::new();
        let w = Rc::downgrade(self);
        click.connect_released(move |g, presses, _, _| {
            if let Some(d) = w.upgrade() {
                let ctrl = g
                    .current_event_state()
                    .contains(gdk::ModifierType::CONTROL_MASK);
                d.click(i, if ctrl { Key::CtrlEnter } else { Key::Enter }, presses);
            }
        });
        row.add_controller(click);
        row
    }

    fn icon(&self, icon: &Icon) -> gtk::Widget {
        let wrap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        wrap.add_css_class("icon");
        wrap.set_valign(gtk::Align::Center);
        wrap.set_size_request(46, 46);
        wrap.set_hexpand(false);
        wrap.set_halign(gtk::Align::Start);
        let text = |t: &str, tone: Tone| {
            let l = label(t, &["glyph", tone.class()]);
            l.set_xalign(0.5);
            l.set_yalign(0.5);
            l.set_justify(gtk::Justification::Center);
            l.upcast::<gtk::Widget>()
        };
        let child: gtk::Widget = match icon {
            Icon::Named(name) if name.starts_with('/') => {
                let img = gtk::Image::from_file(name);
                img.set_pixel_size(36);
                img.upcast()
            }
            Icon::Named(name) => {
                let theme = gtk::IconTheme::for_display(&WidgetExt::display(self.drawer.window()));
                if theme.has_icon(name) {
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
            Icon::Image(path) => match self.thumbs.borrow().get(path) {
                Some(Some(tex)) => {
                    let p = gtk::Picture::for_paintable(tex);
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
                    let p = gtk::Picture::new();
                    p.set_content_fit(gtk::ContentFit::Cover);
                    p.set_can_shrink(true);
                    p.set_size_request(46, 46);
                    let mut pending = self.thumb_pending.borrow_mut();
                    let first = !pending.contains_key(path);
                    pending.entry(path.clone()).or_default().push(p.downgrade());
                    drop(pending);
                    if first {
                        self.thumb_loader.request(
                            path.clone(),
                            96,
                            96,
                            self.thumb_gen.get(),
                            false,
                        );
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
        wrap.upcast()
    }

    fn apply_thumb(&self, epoch: u64, path: PathBuf, img: Option<DecodedThumb>) {
        if epoch != self.thumb_gen.get() {
            return;
        }
        let tex = img.map(preview::to_texture);
        self.thumbs.borrow_mut().insert(path.clone(), tex.clone());
        if let Some(waiters) = self.thumb_pending.borrow_mut().remove(&path)
            && let Some(tex) = tex
        {
            for w in waiters {
                if let Some(pic) = w.upgrade() {
                    pic.set_paintable(Some(&tex));
                }
            }
        }
    }

    fn mark_selected(&self) {
        let sel = self.selected.get();
        let target = {
            let widgets = self.row_widgets.borrow();
            for (i, w) in widgets.iter().enumerate() {
                if i == sel {
                    w.add_css_class("selected");
                } else {
                    w.remove_css_class("selected");
                }
            }
            widgets.get(sel).cloned()
        };
        // Defer scroll-into-view until after GTK allocates row geometry so the
        // first and last rows never clip on open.
        if let Some(w) = target {
            let list = self.list.clone();
            let scroller = self.scroller.clone();
            glib::idle_add_local_once(move || {
                if let Some(b) = w.compute_bounds(&list) {
                    let adj = scroller.vadjustment();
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
        let esc_label = if self.open.borrow().acts_of.is_some() {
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
            .map(|a| (a.key.label(), a.label.clone()))
            .collect();
        let mut right: Vec<(String, String)> = vec![];
        if it.acts.len() > 1 && self.open.borrow().acts_of.is_none() {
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
        self.select(s as usize);
    }

    fn select(self: &Rc<Self>, i: usize) {
        self.selected.set(i);
        self.again.borrow_mut().reset();
        self.mark_selected();
        self.say_tiles();
        self.update_preview();
        self.footer_hints();
    }

    /// An arrow key on the tiles. It starts from all of them again.
    fn step_tiles(self: &Rc<Self>, dir: Dir) {
        self.entry.set_text("");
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
        let grid_cols = if self.open.borrow().acts_of.is_none() {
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
                if self.open.borrow().acts_of.is_some() {
                    self.open.borrow_mut().acts_of = None;
                    self.selected.set(0);
                    self.render();
                } else {
                    self.drawer.close(Close::Escape);
                }
                stop
            }
            K::Down | K::KP_Down => {
                self.step(grid_cols.unwrap_or(1), false);
                stop
            }
            K::Up | K::KP_Up => {
                self.step(-grid_cols.unwrap_or(1), false);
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
                    self.activate(Key::Ctrl(c), false);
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
        if o.dmenu.is_some() || o.alt_tab {
            return None;
        }
        Some(query::parse(&self.entry.text(), o.base).mode.neighbor(back))
    }

    /// Switches the open box to `mode`, from its first row.
    fn enter(self: &Rc<Self>, mode: Mode) {
        {
            let mut o = self.open.borrow_mut();
            o.base = mode;
            o.acts_of = None;
        }
        self.again.borrow_mut().reset();
        self.entry.set_placeholder_text(Some(mode.placeholder()));
        self.selected.set(0);
        self.suppress_changed.set(true);
        self.entry.set_text("");
        self.suppress_changed.set(false);
        self.cur_mode.set(mode);
        self.refresh_for(mode, false);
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
        let cur = self.shown.borrow().get(self.selected.get()).cloned();
        let leaving = self.open.borrow().acts_of.is_some();
        if leaving {
            self.open.borrow_mut().acts_of = None;
        } else if let Some(it) = cur.filter(|it| it.acts.len() > 1) {
            self.open.borrow_mut().acts_of = Some(it);
        } else {
            return;
        }
        self.selected.set(0);
        self.render();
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
        self.activate(key, presses > 1);
    }

    /// Runs what `key` does on the selected row. `repeat`: the key is held
    /// down or the click is part of a double click, so it can't confirm.
    fn activate(self: &Rc<Self>, key: Key, repeat: bool) {
        if self.open.borrow().busy {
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
                } else if self.view() == View::Tiles {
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
                        .flash(&warn, NoticeTone::Error, bar_anchor::widgets::AGAIN);
                }
            }
            a => {
                self.again.borrow_mut().reset();
                self.run(&it, a);
            }
        }
    }

    fn run(self: &Rc<Self>, it: &Item, action: Action) {
        let cfg = self.cfg.borrow().clone();
        let remember = !matches!(
            it.source,
            Source::Line | Source::Calc | Source::Web | Source::Run | Source::Capture
        ) && !it.id.ends_with(":empty")
            && !matches!(
                action,
                Action::Say(_)
                    | Action::Query(_)
                    | Action::Mode(_)
                    | Action::ClipForget(_)
                    | Action::ClipPin(_)
            );
        if remember {
            let mut h = self.history.borrow_mut();
            h.pick(&it.id, time::now());
            let _ = h.save(&paths::history_file());
        }
        let closes = action.closes();
        let mut paste = false;
        let result: Result<(), String> = match action {
            Action::Spawn { argv, dir } => concourse_core::proc::detach(&argv, dir.as_deref())
                .map_err(|e| format!("{}: {e}", argv.first().cloned().unwrap_or_default())),
            Action::Run { argv, dir } => {
                self.open.borrow_mut().busy = true;
                self.footer_hints();
                let tx = self.tx.clone();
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
                    let _ = tx.send_blocking(Msg::Ran(r));
                });
                Ok(())
            }
            Action::Launch { argv, terminal, .. } => act::launch(&cfg, &argv, terminal, None),
            Action::Terminal { line, dir } => act::terminal(&cfg, &line, dir.as_deref()),
            Action::Dispatch(expr) => act::dispatch(&expr),
            Action::Copy { text, paste: p } => {
                paste = p;
                act::copy(text.as_bytes(), None)
            }
            Action::Clip { hash, paste: p } => {
                paste = p;
                let store = Store::new(paths::clip_dir());
                match store.list(time::now()).into_iter().find(|e| e.hash == hash) {
                    Some(e) => match std::fs::read(store.blob(&e)) {
                        Ok(bytes) => {
                            act::copy(&bytes, (e.kind == Kind::Image).then_some("image/png"))
                        }
                        Err(err) => Err(format!("clipboard history: {err}")),
                    },
                    None => Err("that entry is gone".into()),
                }
            }
            Action::ClipPin(hash) => {
                let r = Store::new(paths::clip_dir())
                    .set_pinned(&hash, None, time::now())
                    .map(|to| {
                        let mut d = self.data.borrow_mut();
                        if let Some(cache) = d.clip_cache.as_mut() {
                            for e in cache.entries.iter_mut().filter(|e| e.hash == hash) {
                                e.pinned = to;
                            }
                        }
                        d.asked.remove("clips");
                    })
                    .map_err(|e| e.to_string());
                self.render();
                r
            }
            Action::ClipForget(hash) => {
                let r = Store::new(paths::clip_dir())
                    .forget(&hash, time::now())
                    .map(|()| {
                        let mut d = self.data.borrow_mut();
                        if let Some(cache) = d.clip_cache.as_mut() {
                            cache.entries.retain(|e| e.hash != hash);
                            cache.excerpts.remove(&hash);
                        }
                        d.asked.remove("clips");
                    })
                    .map_err(|e| e.to_string());
                self.clip_entries.borrow_mut().retain(|e| e.hash != hash);
                self.clear_thumbs();
                self.render();
                r
            }
            Action::Focus(addr) => act::dispatch(&concourse_core::hypr::focus_expr(&addr)),
            Action::CloseWindow(addr) => {
                let r = act::dispatch(&concourse_core::hypr::close_expr(&addr));
                // The list catches up once the window is gone.
                let w = Rc::downgrade(self);
                glib::timeout_add_local_once(Duration::from_millis(250), move || {
                    if let Some(d) = w.upgrade() {
                        d.here.borrow_mut().windows = sources::here().windows;
                        d.render();
                    }
                });
                r
            }
            Action::Bring(addr) => {
                let ws = self.here.borrow().workspace;
                act::dispatch(&concourse_core::hypr::bring_expr(&addr, ws))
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
                self.entry.set_text(&q);
                self.entry.set_position(-1);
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
            } => act::open_editor(&cfg, &self.here.borrow().windows, &path, line, workspace),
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
            Action::MeetingCopy {
                recording,
                title,
                transcript_only,
            } => {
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
            Action::CaptureNote {
                target,
                heading,
                formatted_line,
                create,
                open_after,
                copy_after,
            } => match capture::apply(&target, heading.as_deref(), &formatted_line, create) {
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
                            Some(5),
                        );
                    }
                    Ok(())
                }
                Err(e) => Err(format!("capture: {e}")),
            },
            Action::SaveMeetingNote {
                recording_path,
                title,
                started,
                brief_path,
                transcript_path,
                marks,
            } => {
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
                        act::open_editor(&cfg, &self.here.borrow().windows, &dest, None, Some(5))
                    }
                    Err(e) => Err(format!("save meeting note: {e}")),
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
            Ok(()) if closes => {
                self.drawer.close(Close::Asked);
                if paste {
                    let class = self.here.borrow().class.clone();
                    glib::timeout_add_local_once(Duration::from_millis(140), move || {
                        if let Err(e) = act::paste(&cfg, &class) {
                            eprintln!("concourse-board: {e}");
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

fn part_used_in(part: &Part, mode: Mode) -> bool {
    match part {
        Part::Daemon(_) => true,
        Part::Apps(_) => matches!(mode, Mode::All | Mode::Apps),
        Part::Binds(_) => mode == Mode::All,
        Part::Yard(_) | Part::Summary(_) => matches!(mode, Mode::All | Mode::Yard | Mode::Power),
        Part::Cards(_) => matches!(mode, Mode::All | Mode::Add),
        Part::Repos(_) => matches!(mode, Mode::All | Mode::Files),
        Part::Agenda(_) => matches!(mode, Mode::All | Mode::Transcripts | Mode::MarkNote),
        Part::Tannoy(_) | Part::Tablet(_) => mode == Mode::All,
        Part::Layover(_) => matches!(mode, Mode::All | Mode::Power),
        Part::Files(_) => matches!(mode, Mode::All | Mode::Files),
        Part::Clips(_) => mode == Mode::Clip,
        Part::Docs(_) => matches!(mode, Mode::All | Mode::Notes | Mode::Capture),
        Part::Symbols(_) => mode == Mode::Symbols,
        Part::Notifs(_) => mode == Mode::Notifs,
        Part::Logbook(_) => matches!(mode, Mode::All | Mode::Transcripts | Mode::MarkNote),
    }
}

fn highlight_markup(title: &str, indices: &[usize], hex: &str) -> String {
    let runs = matcher::merge_runs(indices);
    let mut out = String::with_capacity(title.len() + runs.len() * 64);
    let mut char_pos = 0usize;
    let mut byte_pos = 0usize;
    let mut chars = title.char_indices();
    let advance_to = |target: usize,
                      char_pos: &mut usize,
                      byte_pos: &mut usize,
                      chars: &mut std::str::CharIndices<'_>| {
        while *char_pos < target {
            let Some((_, ch)) = chars.next() else {
                break;
            };
            *byte_pos += ch.len_utf8();
            *char_pos += 1;
        }
        *byte_pos
    };
    for (start, end) in runs {
        let plain_from = byte_pos;
        let plain_to = advance_to(start, &mut char_pos, &mut byte_pos, &mut chars);
        if plain_to > plain_from {
            out.push_str(&glib::markup_escape_text(&title[plain_from..plain_to]));
        }
        let hi_from = byte_pos;
        let hi_to = advance_to(end, &mut char_pos, &mut byte_pos, &mut chars);
        if hi_to > hi_from {
            out.push_str("<span weight=\"heavy\" underline=\"single\" foreground=\"");
            out.push_str(hex);
            out.push_str("\">");
            out.push_str(&glib::markup_escape_text(&title[hi_from..hi_to]));
            out.push_str("</span>");
        }
    }
    if byte_pos < title.len() {
        out.push_str(&glib::markup_escape_text(&title[byte_pos..]));
    }
    out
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
