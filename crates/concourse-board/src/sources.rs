//! What the box shows, read off the main thread. Each source is read on its
//! own thread and arrives as a [`Part`]; the box keeps the last of each, so
//! an open shows what it had at once and updates as fresher parts arrive.

use concourse_core::clip::{Entry as ClipEntry, Kind as ClipKind, Store as ClipStore};
use concourse_core::config::Config;
use concourse_core::docs::{self, Doc};
use concourse_core::files::FileIndex;
use concourse_core::hypr::{self, Client, RawBind, Workspace};
use concourse_core::item::Item;
use concourse_core::lamps::{
    Card, Day, LogbookStatus, Notif, Recording, Snapshot, Tablet, Tannoy, YardSummary, YardTask,
};
use concourse_core::power;
use concourse_core::protocol::{Request, State};
use concourse_core::repos::Repo;
use concourse_core::symbols::Symbol;
use concourse_core::{desktop, files, paths, proc, repos, rows};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// How long a lamp's CLI may take before the box goes on without it.
const LIMIT: Duration = Duration::from_secs(4);
/// Maximum bytes read per text clipboard blob for in-memory search.
pub const CLIP_SEARCH_BYTES: usize = 64 * 1024;

pub struct ClipCache {
    pub mtime: Option<SystemTime>,
    pub entries: Vec<ClipEntry>,
    pub excerpts: HashMap<String, String>,
}

pub enum Part {
    Apps(Vec<Item>),
    Binds(Vec<Item>),
    Yard(Vec<YardTask>),
    Summary(YardSummary),
    Cards(Vec<Card>),
    Repos(Vec<Repo>),
    Agenda(Vec<Day>),
    Tannoy(Option<Tannoy>),
    Tablet(Option<Tablet>),
    Layover(power::Layover),
    Files(Arc<FileIndex>),
    Clips(ClipCache),
    Docs(Arc<Vec<Doc>>),
    Symbols(Arc<Vec<Symbol>>),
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

pub fn here() -> Here {
    let windows = bar_anchor::windows()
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
        .unwrap_or_default();
    let workspace = bar_anchor::active_workspace()
        .ok()
        .flatten()
        .map_or(1, |w| w.id);
    let active = bar_anchor::active_window().ok().flatten();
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

pub fn apps() -> Part {
    let entries = desktop::load(&desktop::dirs(), &desktop::current_desktops());
    Part::Apps(rows::apps(&entries))
}

/// Compositor binds with their descriptions, and the dispatch each runs
/// where the Lua config says it plainly.
pub fn binds() -> Part {
    match bar_anchor::binds() {
        Ok(list) => {
            let mut lua = std::collections::BTreeMap::new();
            let raw: Vec<RawBind> = list
                .into_iter()
                .map(|b| {
                    if let Some(expr) = b.lua_dispatch {
                        lua.insert(b.description.clone(), expr);
                    }
                    RawBind {
                        modmask: b.modmask,
                        key: b.key,
                        keycode: b.keycode,
                        description: b.description,
                        has_description: b.has_description,
                        mouse: b.mouse,
                        release: b.release,
                        submap: b.submap,
                    }
                })
                .collect();
            Part::Binds(rows::binds(&hypr::binds(&raw, &lua)))
        }
        Err(e) => {
            if e.is_unsupported() {
                eprintln!("concourse-board: binds unavailable: {e}");
            }
            Part::Binds(vec![])
        }
    }
}

pub fn yard() -> Vec<Part> {
    std::thread::scope(|s| {
        let ls_h = s.spawn(|| {
            // One task in a shape this does not know is skipped, not the list.
            json::<Vec<serde_json::Value>>("yard", &["ls", "--json"]).map(|v| {
                let tasks: Vec<YardTask> = v
                    .into_iter()
                    .filter_map(|t| serde_json::from_value(t).ok())
                    .collect();
                Part::Yard(tasks)
            })
        });
        let sum_h = s.spawn(|| json::<YardSummary>("yard", &["summary"]).map(Part::Summary));
        let mut out = vec![];
        if let Ok(Some(p)) = ls_h.join() {
            out.push(p);
        }
        if let Ok(Some(p)) = sum_h.join() {
            out.push(p);
        }
        out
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

pub fn clips_if_changed(prev_mtime: Option<SystemTime>, force: bool) -> Option<Part> {
    let store = ClipStore::new(paths::clip_dir());
    let mtime = store.index_mtime();
    if !force && mtime == prev_mtime {
        return None;
    }
    let entries = store.list(concourse_core::time::now());
    let mut excerpts = HashMap::new();
    for e in &entries {
        if e.kind == ClipKind::Text
            && let Some(t) = store.excerpt(e, CLIP_SEARCH_BYTES)
        {
            excerpts.insert(e.hash.clone(), t);
        }
    }
    Some(Part::Clips(ClipCache {
        mtime,
        entries,
        excerpts,
    }))
}

pub fn docs(cfg: &Config) -> Part {
    Part::Docs(Arc::new(docs::scan(&cfg.notes)))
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
    writeln!(s, "{}", serde_json::to_string(req).ok()?).ok()?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).ok()?;
    serde_json::from_str(line.trim()).ok()
}

/// The symbols table, with GTK's emoji (and their keywords) first.
pub fn symbols(emoji: Vec<Symbol>) -> Part {
    let mut all = emoji;
    all.extend(concourse_core::symbols::table());
    Part::Symbols(Arc::new(all))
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
