//! What the box shows, read off the main thread. Each source is read on its
//! own thread and arrives as a [`Part`]; the box keeps the last of each, so
//! an open shows what it had at once and updates as fresher parts arrive.

use concourse_core::clip::{Entry as ClipEntry, Kind as ClipKind, Store as ClipStore};
use concourse_core::config::Config;
use concourse_core::docs::{self, Doc};
use concourse_core::files::FileIndex;
use concourse_core::hypr::{self, Client, Workspace};
use concourse_core::item::{Item, Leave};
use concourse_core::lamps::{
    Card, Day, LogbookStatus, Notif, Recording, Snapshot, Tablet, Tannoy, YardSummary, YardTask,
};
use concourse_core::memory::{self, MemoryStats};
use concourse_core::power;
use concourse_core::protocol::{Request, State};
use concourse_core::repos::Repo;
use concourse_core::rows::{self, Ctx};
use concourse_core::symbols::{Symbol, SymbolGroup};
use concourse_core::{desktop, files, paths, proc, repos};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

/// How long a lamp's CLI may take before the box goes on without it.
const LIMIT: Duration = Duration::from_secs(4);
/// Maximum bytes read per text clipboard blob for in-memory search.
pub const CLIP_SEARCH_BYTES: usize = 64 * 1024;

type Job = Box<dyn FnOnce() + Send>;

struct PoolState {
    queue: VecDeque<Job>,
    closed: bool,
}

/// Fixed-size thread pool for background source refreshes.
pub struct WorkerPool {
    state: Arc<(Mutex<PoolState>, Condvar)>,
}

impl WorkerPool {
    pub fn new(threads: usize) -> WorkerPool {
        let state = Arc::new((
            Mutex::new(PoolState {
                queue: VecDeque::new(),
                closed: false,
            }),
            Condvar::new(),
        ));
        for _ in 0..threads.max(1) {
            let st = state.clone();
            std::thread::spawn(move || {
                loop {
                    let job = {
                        let (lock, cv) = &*st;
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while guard.queue.is_empty() && !guard.closed {
                            guard = cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        match guard.queue.pop_front() {
                            Some(j) => j,
                            None => return,
                        }
                    };
                    job();
                }
            });
        }
        WorkerPool { state }
    }

    pub fn spawn(&self, f: impl FnOnce() + Send + 'static) {
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.closed {
            guard.queue.push_back(Box::new(f));
            cv.notify_one();
        }
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
        cv.notify_all();
    }
}

#[derive(Clone)]
pub struct ClipCache {
    pub mtime: Option<SystemTime>,
    pub entries: Vec<ClipEntry>,
    pub excerpts: HashMap<String, Arc<str>>,
}

#[derive(Clone)]
pub struct SymbolBundle {
    pub symbols: Arc<Vec<Symbol>>,
    pub rows: Arc<Vec<Item>>,
    pub groups: [Vec<usize>; 6],
    pub paste: bool,
}

impl SymbolBundle {
    pub fn indices(&self, grp: SymbolGroup) -> &[usize] {
        &self.groups[symbol_group_slot(grp)]
    }
}

fn symbol_group_slot(grp: SymbolGroup) -> usize {
    match grp {
        SymbolGroup::All => 0,
        SymbolGroup::Arrows => 1,
        SymbolGroup::Math => 2,
        SymbolGroup::Greek => 3,
        SymbolGroup::Ui => 4,
        SymbolGroup::Emoji => 5,
    }
}

pub enum Part {
    Apps {
        rows: Vec<Item>,
        entries: Arc<Vec<desktop::Entry>>,
        mime_db: Arc<desktop::MimeDb>,
    },
    Binds(Vec<Item>),
    YardAll {
        tasks: Option<Vec<YardTask>>,
        summary: Option<YardSummary>,
    },
    Cards(Vec<Card>),
    Repos(Vec<Repo>),
    Agenda(Vec<Day>),
    Tannoy(Option<Tannoy>),
    Tablet(Option<Tablet>),
    Layover(power::Layover),
    Preflight(Option<power::Preflight>),
    Files(Arc<FileIndex>),
    Clips(u64, ClipCache),
    Docs(Arc<Vec<Doc>>),
    MemoryStats(MemoryStats),
    Symbols(SymbolBundle),
    Notifs(Result<Vec<Notif>, String>),
    Logbook(Option<Box<LogbookStatus>>),
    Daemon(Option<State>),
}

/// The window state, read on the main thread at each open: it decides
/// where things go and is quick (a local socket).
#[derive(Debug, Clone, Default)]
pub struct Here {
    pub windows: Vec<Client>,
    pub workspace: i64,
    pub class: String,
    pub pid: i64,
}

pub fn windows_only() -> Vec<Client> {
    bar_anchor::windows()
        .ok()
        .map(|list| {
            let clients = list
                .into_iter()
                .map(|w| Client {
                    address: w.id,
                    mapped: w.mapped,
                    hidden: w.hidden,
                    workspace: Workspace {
                        id: w.workspace_id,
                        name: w.workspace_name,
                    },
                    class: w.app_id,
                    title: w.title,
                    initial_class: w.initial_app_id,
                    pid: w.pid.unwrap_or(0),
                    focus_history_id: w.focus_history_id.unwrap_or(i64::MAX),
                })
                .collect();
            hypr::windows(clients)
        })
        .unwrap_or_default()
}

pub fn here() -> Here {
    let (windows, workspace, active) = std::thread::scope(|s| {
        let wh = s.spawn(windows_only);
        let wsh = s.spawn(|| {
            bar_anchor::active_workspace()
                .ok()
                .flatten()
                .map_or(1, |w| w.id)
        });
        let ah = s.spawn(|| bar_anchor::active_window().ok().flatten());
        (
            wh.join().unwrap_or_default(),
            wsh.join().unwrap_or(1),
            ah.join().ok().flatten(),
        )
    });
    let class = active
        .as_ref()
        .map(|w| w.app_id.clone())
        .unwrap_or_default();
    let pid = active.and_then(|w| w.pid).unwrap_or(0);
    Here {
        windows,
        workspace,
        class,
        pid,
    }
}

fn cli(name: &str, args: &[&str]) -> Option<String> {
    let prog = paths::program(name);
    if !prog.exists() {
        return None;
    }
    let p = prog.display().to_string();
    let mut argv = vec![p.as_str()];
    argv.extend_from_slice(args);
    match proc::output(&argv, LIMIT) {
        Ok(s) => Some(s),
        Err(e) => {
            eprintln!("concourse-board: {name}: {e}");
            None
        }
    }
}

fn json<T: serde::de::DeserializeOwned>(name: &str, args: &[&str]) -> Option<T> {
    let out = cli(name, args)?;
    match serde_json::from_str(&out) {
        Ok(v) => Some(v),
        Err(e) => {
            eprintln!("concourse-board: {name} {}: {e}", args.join(" "));
            None
        }
    }
}

/// [`json`] for a tool whose exit code says how things stand and not whether
/// it answered: its stdout counts either way.
fn json_any_exit<T: serde::de::DeserializeOwned>(
    name: &str,
    args: &[&str],
    limit: Duration,
) -> Option<T> {
    let prog = paths::program(name);
    if !prog.exists() {
        return None;
    }
    let p = prog.display().to_string();
    let mut argv = vec![p.as_str()];
    argv.extend_from_slice(args);
    let why = match proc::output_any(&argv, limit) {
        Ok((status, out, err)) => match serde_json::from_str(&out) {
            Ok(v) => return Some(v),
            Err(_) if !status.success() && !err.trim().is_empty() => err.trim().to_string(),
            Err(e) => e.to_string(),
        },
        Err(e) => e,
    };
    eprintln!("concourse-board: {name} {}: {why}", args.join(" "));
    None
}

pub fn apps() -> Part {
    let data_dirs = desktop::data_dirs();
    let app_dirs: Vec<PathBuf> = data_dirs.iter().map(|d| d.join("applications")).collect();
    let all = desktop::load_all(&app_dirs, &desktop::current_desktops());
    let visible: Vec<_> = all
        .iter()
        .filter(|e| !e.no_display && !e.wrong_desktop)
        .cloned()
        .collect();
    let mime_db = Arc::new(desktop::MimeDb::load(&data_dirs));
    Part::Apps {
        rows: rows::apps(&visible),
        entries: Arc::new(all),
        mime_db,
    }
}

/// Queries the effective default `.desktop` id for `mime`. Prefers `lamproom
/// defaults get` (which reads live files directly without GLib's stat cache)
/// and falls back to `gio::AppInfo::default_for_type`.
pub fn query_default_app(mime: &str) -> Option<String> {
    use gtk::gio::prelude::AppInfoExt;
    if mime.is_empty() {
        return None;
    }
    if let Some(val) = json::<serde_json::Value>("lamproom", &["defaults", "get", mime, "--json"]) {
        return val
            .get("effective")
            .and_then(|e| e.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    gtk::gio::AppInfo::default_for_type(mime, false)
        .and_then(|a| a.id())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

/// Detects the MIME type and effective default handler for `path` off-thread.
pub fn probe_open_with(path: &Path) -> (String, Option<String>) {
    use gtk::gio::prelude::FileExt;
    let file = gtk::gio::File::for_path(path);
    let raw = file
        .query_info(
            "standard::content-type,standard::fast-content-type",
            gtk::gio::FileQueryInfoFlags::NONE,
            gtk::gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|info| {
            info.content_type()
                .or_else(|| info.attribute_string("standard::fast-content-type"))
        })
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            if path.is_dir() {
                "inode/directory".to_owned()
            } else {
                gtk::gio::content_type_guess(Some(path), None).0.to_string()
            }
        });
    let mut mime = raw.trim().to_owned();
    if mime.eq_ignore_ascii_case("application/x-zerosize") {
        let guessed = gtk::gio::content_type_guess(Some(path), None).0.to_string();
        let g = guessed.trim();
        if !g.is_empty()
            && !g.eq_ignore_ascii_case("application/octet-stream")
            && !g.eq_ignore_ascii_case("application/x-zerosize")
        {
            mime = g.to_owned();
        }
    }
    let current_default = query_default_app(&mime);
    (mime, current_default)
}

/// Compositor binds with their descriptions, and what each runs where the
/// config says it plainly.
pub fn binds() -> Part {
    Part::Binds(match hypr::read_binds() {
        Ok(list) => rows::binds(&list),
        Err(e) => {
            eprintln!("concourse-board: binds unavailable: {e}");
            vec![]
        }
    })
}

/// What `lamproom-session` says leaving would cut off, or nothing when it is
/// not installed or does not answer. It asks four tools, 2 s each at most.
pub fn preflight(how: Leave) -> Option<power::Preflight> {
    // It exits with a failure when something blocks.
    json_any_exit(
        "lamproom-session",
        &["preflight", "--action", how.name(), "--json"],
        Duration::from_secs(10),
    )
}

/// Switchyard's tasks and machines; neither when it does not answer.
pub fn yard() -> Part {
    std::thread::scope(|s| {
        let ls_h = s.spawn(|| {
            // One task in a shape this does not know is skipped, not the list.
            json::<Vec<serde_json::Value>>("yard", &["ls", "--json"]).map(|v| {
                v.into_iter()
                    .filter_map(|t| serde_json::from_value::<YardTask>(t).ok())
                    .collect::<Vec<_>>()
            })
        });
        // It exits 1 while something is red.
        let sum_h = s.spawn(|| json_any_exit::<YardSummary>("yard", &["summary"], LIMIT));
        let tasks = ls_h.join().ok().flatten();
        let summary = sum_h.join().ok().flatten();
        Part::YardAll { tasks, summary }
    })
}

pub fn cards() -> Option<Part> {
    json::<Snapshot>("waybill", &["snapshot"]).map(|s| Part::Cards(s.cards))
}

pub fn repos(cfg: &Config) -> Part {
    let roots: Vec<PathBuf> = cfg.repos.roots.iter().map(|r| paths::expand(r)).collect();
    Part::Repos(repos::scan(&roots))
}

pub fn agenda() -> Option<Part> {
    json::<Vec<Day>>("timetable", &["agenda", "--json"]).map(Part::Agenda)
}

pub fn tannoy() -> Part {
    Part::Tannoy(json::<Tannoy>("tannoy", &["status", "--json"]))
}

pub fn tablet() -> Part {
    Part::Tablet(json::<Tablet>("tablet", &["status", "--json"]))
}

/// Whether Layover holds the saver now.
/// `layover status` fails when its daemon is not running.
pub fn layover() -> Part {
    Part::Layover(match cli("layover", &["status"]) {
        Some(_) => power::Layover::Running,
        None => power::Layover::Away,
    })
}

pub fn files() -> Part {
    Part::Files(Arc::new(files::read_index(&paths::files_index())))
}

pub fn clips_if_changed(
    clip_gen: u64,
    prev_mtime: Option<SystemTime>,
    prev_excerpts: HashMap<String, Arc<str>>,
    force: bool,
) -> Option<Part> {
    let store = ClipStore::new(paths::clip_dir());
    let mtime = store.index_mtime();
    if !force && mtime == prev_mtime {
        return None;
    }
    let entries = store.list(concourse_core::time::now());
    let mut excerpts = HashMap::with_capacity(entries.len());
    for e in &entries {
        // A secret is found by where it came from, never by its letters.
        if e.kind == ClipKind::Text && !e.is_secret() {
            if let Some(existing) = prev_excerpts.get(&e.hash) {
                excerpts.insert(e.hash.clone(), existing.clone());
            } else if let Some(t) = store.excerpt(e, CLIP_SEARCH_BYTES) {
                excerpts.insert(e.hash.clone(), Arc::from(t));
            }
        }
    }
    Some(Part::Clips(
        clip_gen,
        ClipCache {
            mtime,
            entries,
            excerpts,
        },
    ))
}

pub fn docs(cfg: &Config, prev: Option<Arc<Vec<Doc>>>) -> Part {
    let prev_slice = prev.as_deref().map_or(&[][..], Vec::as_slice);
    Part::Docs(Arc::new(docs::scan_incremental(&cfg.notes, prev_slice)))
}

pub fn memory_stats() -> Part {
    Part::MemoryStats(memory::stats(&paths::memory_db()))
}

pub fn notifs(since: &str) -> Part {
    let prog = paths::program("telegraph");
    if !prog.exists() {
        return Part::Notifs(Err("Telegraph is not installed".into()));
    }
    let p = prog.display().to_string();
    match proc::output(
        &[&p, "ls", "--json", "--since", since, "--limit", "300"],
        LIMIT,
    ) {
        Ok(s) => Part::Notifs(serde_json::from_str(&s).map_err(|e| e.to_string())),
        Err(e) => Part::Notifs(Err(e)),
    }
}

pub fn logbook() -> Part {
    if let Some(st) = json::<LogbookStatus>("logbook", &["status", "--json"]) {
        return Part::Logbook(Some(Box::new(st)));
    }
    let recs = json::<Vec<Recording>>("logbook", &["list", "--json"]).unwrap_or_default();
    if recs.is_empty() {
        Part::Logbook(None)
    } else {
        Part::Logbook(Some(Box::new(LogbookStatus {
            recordings: recs,
            ..Default::default()
        })))
    }
}

pub fn daemon() -> Part {
    Part::Daemon(daemon_state(&Request::State))
}

pub fn daemon_state(req: &Request) -> Option<State> {
    daemon_state_within(req, Duration::from_secs(2))
}

/// The daemon's answer, or nothing when it takes longer than `wait`.
pub fn daemon_state_within(req: &Request, wait: Duration) -> Option<State> {
    use std::io::{BufRead, BufReader, Write};
    let mut s = std::os::unix::net::UnixStream::connect(paths::daemon_socket()).ok()?;
    let _ = s.set_read_timeout(Some(wait));
    let mut buf = serde_json::to_vec(req).ok()?;
    buf.push(b'\n');
    s.write_all(&buf).ok()?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).ok()?;
    serde_json::from_str(line.trim()).ok()
}

/// Maintains a persistent `Request::Subscribe` stream to the daemon socket so
/// share verdicts and state updates arrive immediately without per-open RPCs.
pub fn watch_daemon(tx: async_channel::Sender<crate::board::Msg>) {
    use std::io::{BufRead, BufReader, Write};
    const BACKOFF_MS: [u64; 5] = [100, 250, 500, 1000, 2000];
    std::thread::spawn(move || {
        let mut attempt = 0usize;
        let mut req_bytes = serde_json::to_vec(&Request::Subscribe).unwrap_or_default();
        req_bytes.push(b'\n');
        let mut line = String::with_capacity(256);
        let mut was_connected = false;
        loop {
            let mut got_event = false;
            if let Ok(mut stream) = std::os::unix::net::UnixStream::connect(paths::daemon_socket())
            {
                let _ = stream.set_read_timeout(None);
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                if stream.write_all(&req_bytes).is_ok() {
                    let mut reader = BufReader::new(stream);
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                if let Ok(state) = serde_json::from_str::<State>(line.trim()) {
                                    got_event = true;
                                    was_connected = true;
                                    attempt = 0;
                                    if tx
                                        .send_blocking(crate::board::Msg::DaemonEvent(Some(state)))
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if was_connected {
                was_connected = false;
                if tx
                    .send_blocking(crate::board::Msg::DaemonEvent(None))
                    .is_err()
                {
                    return;
                }
            }
            let ms = BACKOFF_MS[attempt.min(BACKOFF_MS.len() - 1)];
            if !got_event {
                attempt = (attempt + 1).min(BACKOFF_MS.len() - 1);
            }
            std::thread::sleep(Duration::from_millis(ms));
        }
    });
}

/// The symbols table, with GTK's emoji (and their keywords) first, plus
/// precomputed row items and per-group index lists.
pub fn symbols(emoji: Vec<Symbol>, cfg: &Config) -> Part {
    let mut all = emoji;
    all.extend(concourse_core::symbols::table());
    let order: Vec<usize> = (0..all.len()).collect();
    let ctx = Ctx {
        now: 0.0,
        config: cfg,
        workspace: 1,
        paste: cfg.clip.paste,
    };
    let built_rows = rows::symbols(&all, &order, &ctx);
    let mut groups: [Vec<usize>; 6] = Default::default();
    groups[0] = order;
    for (i, s) in all.iter().enumerate() {
        let slot = symbol_group_slot(s.group());
        if slot != 0 {
            groups[slot].push(i);
        }
    }
    Part::Symbols(SymbolBundle {
        symbols: Arc::new(all),
        rows: Arc::new(built_rows),
        groups,
        paste: cfg.clip.paste,
    })
}

/// The working directory of the deepest process under `pid`: in a
/// terminal, the shell (or the program the shell runs).
pub fn leaf_cwd(pid: i64) -> Option<PathBuf> {
    if pid <= 0 {
        return None;
    }
    let mut p = pid;
    for _ in 0..8 {
        let mut kids = vec![];
        if let Ok(rd) = std::fs::read_dir(format!("/proc/{p}/task")) {
            for t in rd.flatten() {
                if let Ok(s) = std::fs::read_to_string(t.path().join("children")) {
                    kids.extend(s.split_whitespace().filter_map(|k| k.parse::<i64>().ok()));
                }
            }
        }
        // The newest child is most likely the one in front.
        match kids.into_iter().max() {
            Some(k) => p = k,
            None => break,
        }
    }
    std::fs::read_link(format!("/proc/{p}/cwd")).ok()
}

/// The directories the box counts as "at work" for files: the repos with
/// commits in the last two weeks, and the focused terminal's.
pub fn work_roots(repos: &[Repo], cwd: Option<&Path>, now: f64) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = repos
        .iter()
        .filter(|r| r.touched > now - 14.0 * 86400.0)
        .map(|r| r.path.clone())
        .collect();
    if let Some(c) = cwd.and_then(concourse_core::repos::root_of) {
        out.push(c);
    }
    out
}
