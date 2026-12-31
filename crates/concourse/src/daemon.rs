//! `concourse daemon`: the only part that always runs. It keeps
//!
//! - clipboard history and selection ownership on a native Wayland
//!   data-control thread (`ext_data_control_manager_v1` with
//!   `zwlr_data_control_manager_v1` fallback);
//! - the screen share watch, from PipeWire and Logbook, and from the
//!   compositor for clients that copy the screen themselves;
//! - the file index, rebuilt natively with `ignore` when the box asks and
//!   every few minutes;
//!
//! and answers on `daemon.sock` (see `protocol`). One runs per runtime
//! folder: a second exits with 75. When its binary is replaced it exits
//! 0, and systemd (or the next `concourse bar`) starts the new one.

use crate::clipboard::{self, ClipboardHandle};
use bar_anchor::screencast::{self, WatchHandle, WatchUpdate};
use concourse_core::clip::Store;
use concourse_core::config::Config;
use concourse_core::proc;
use concourse_core::protocol::{self, Recording, Request, ScreenWatch, State};
use concourse_core::share::Shares;
use concourse_core::{files, paths, time};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Exit code when another daemon holds the lock.
const TAKEN: i32 = 75;

enum SendOnce {
    Ok(Box<State>),
    ConnectFailed,
    EmptyReply,
    Unsupported,
    Failed(String),
}

fn send_once(payload: &[u8]) -> SendOnce {
    let Ok(mut s) = UnixStream::connect(paths::daemon_socket()) else {
        return SendOnce::ConnectFailed;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    if let Err(e) = s.write_all(payload) {
        return SendOnce::Failed(format!("daemon write failed: {e}"));
    }
    let mut line = String::new();
    match BufReader::with_capacity(512, s).read_line(&mut line) {
        Ok(0) => SendOnce::EmptyReply,
        Ok(_) => {
            let trimmed = line.trim();
            match serde_json::from_str::<State>(trimmed) {
                Ok(st) => SendOnce::Ok(Box::new(st)),
                Err(_) if trimmed.contains("\"error\"") => SendOnce::Unsupported,
                Err(e) => SendOnce::Failed(format!("invalid daemon reply: {e}")),
            }
        }
        Err(e) => SendOnce::Failed(format!("daemon reply failed: {e}")),
    }
}

/// Asks the daemon; with `start`, starts one when none answers.
/// Once a request has been written to a connected daemon, it is never resent.
pub fn request(req: &Request, start: bool) -> Result<State, String> {
    let mut payload = serde_json::to_vec(req).map_err(|e| e.to_string())?;
    payload.push(b'\n');
    match send_once(&payload) {
        SendOnce::Ok(s) => return Ok(*s),
        SendOnce::EmptyReply => return Err("the daemon closed the connection".into()),
        SendOnce::Unsupported => return Err("the daemon rejected the request".into()),
        SendOnce::Failed(e) => return Err(e),
        SendOnce::ConnectFailed => {}
    }
    if !start {
        return Err("the daemon is not running".into());
    }
    spawn()?;
    const BACKOFF_MS: [u64; 5] = [5, 10, 20, 40, 50];
    let mut waited_ms = 0u64;
    let mut step = 0usize;
    while waited_ms < 3000 {
        let ms = BACKOFF_MS[step.min(BACKOFF_MS.len() - 1)];
        std::thread::sleep(Duration::from_millis(ms));
        waited_ms += ms;
        step += 1;
        match send_once(&payload) {
            SendOnce::Ok(s) => return Ok(*s),
            SendOnce::EmptyReply => return Err("the daemon closed the connection".into()),
            SendOnce::Unsupported => return Err("the daemon rejected the request".into()),
            SendOnce::Failed(e) => return Err(e),
            SendOnce::ConnectFailed => {}
        }
    }
    Err("the daemon did not start; run concourse daemon to see why".into())
}

/// Toggles clipboard pause without ever double-sending on timeout or error.
/// Falls back to `State` + `Pause`/`Resume` only when an older daemon closes
/// the connection immediately with an empty reply.
pub fn request_toggle(secs: u64) -> Result<State, String> {
    let mut payload =
        serde_json::to_vec(&Request::TogglePause { secs }).map_err(|e| e.to_string())?;
    payload.push(b'\n');
    let res = match send_once(&payload) {
        SendOnce::ConnectFailed => {
            spawn()?;
            const BACKOFF_MS: [u64; 5] = [5, 10, 20, 40, 50];
            let mut waited_ms = 0u64;
            let mut step = 0usize;
            let mut out = SendOnce::ConnectFailed;
            while waited_ms < 3000 {
                let ms = BACKOFF_MS[step.min(BACKOFF_MS.len() - 1)];
                std::thread::sleep(Duration::from_millis(ms));
                waited_ms += ms;
                step += 1;
                out = send_once(&payload);
                if !matches!(out, SendOnce::ConnectFailed) {
                    break;
                }
            }
            out
        }
        other => other,
    };
    match res {
        SendOnce::Ok(s) => Ok(*s),
        SendOnce::EmptyReply | SendOnce::Unsupported => match request(&Request::State, false)? {
            s if s.recording == Recording::Paused => request(&Request::Resume, false),
            _ => request(&Request::Pause { secs }, false),
        },
        SendOnce::Failed(e) => Err(e),
        SendOnce::ConnectFailed => {
            Err("the daemon did not start; run concourse daemon to see why".into())
        }
    }
}

/// Starts a daemon in the background: through its systemd unit when one is
/// installed, so it is systemd's to keep. One started beside the unit takes
/// the lock, the unit exits 75 and stands down for good, and the daemon then
/// dies with whatever terminal or bar happened to start it.
pub fn spawn() -> Result<(), String> {
    if unit("start") {
        return Ok(());
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    // A bar that outlives an upgrade runs a file that is gone; the new one is
    // at the same path.
    let me = me.display().to_string();
    let me = me.strip_suffix(" (deleted)").unwrap_or(&me).to_string();
    proc::detach(&[me, "daemon".into()], None).map_err(|e| e.to_string())
}

const UNIT: &str = "concourse.service";

/// Runs `systemctl --user VERB` on the unit; false when there is none (or it
/// failed), or when this is a test instance with its own runtime dir.
pub fn unit(verb: &str) -> bool {
    if std::env::var_os("CONCOURSE_RUNTIME_DIR").is_some() {
        return false;
    }
    proc::output(&["systemctl", "--user", verb, UNIT], Duration::from_secs(5)).is_ok()
}

struct Inner {
    paused_until: Option<f64>,
    shares: Shares,
    screen: ScreenWatch,
    /// Why the clipboard watcher is down, while it is.
    watcher: Option<String>,
    /// Why the last copy could not be stored (a full disk).
    store_problem: Option<String>,
    /// Why the file index could not be built.
    index_problem: Option<String>,
    /// Memory index summary (read from memory.meta.json so daemon never loads SQLite).
    memory_sessions: usize,
    memory_indexed_at: Option<f64>,
    memory_indexing: bool,
    memory_problem: Option<String>,
    memory_every: u64,
    memory_enabled: bool,
    config_problem: Option<String>,
    record: bool,
    /// Seconds between index runs, 0 for none.
    reindex_every: u64,
    indexing: bool,
    files: usize,
    indexed_at: Option<f64>,
    last_scan_at: Option<f64>,
    clips: usize,
    next_expiry: Option<f64>,
    last_sent: Arc<str>,
    cached_line: Arc<str>,
    cached_gen: u64,
    cached_valid_until: Option<f64>,
    last_pause_min: Option<u64>,
    #[cfg(not(target_os = "linux"))]
    subscribers: Vec<Sender<Arc<str>>>,
}

impl Default for Inner {
    fn default() -> Self {
        let empty: Arc<str> = Arc::from("");
        Inner {
            paused_until: None,
            shares: Shares::default(),
            screen: ScreenWatch::default(),
            watcher: None,
            store_problem: None,
            index_problem: None,
            memory_sessions: 0,
            memory_indexed_at: None,
            memory_indexing: false,
            memory_problem: None,
            memory_every: 0,
            memory_enabled: true,
            config_problem: None,
            record: false,
            reindex_every: 0,
            indexing: false,
            files: 0,
            indexed_at: None,
            last_scan_at: None,
            clips: 0,
            next_expiry: None,
            last_sent: empty.clone(),
            cached_line: empty,
            cached_gen: 0,
            cached_valid_until: None,
            last_pause_min: None,
            #[cfg(not(target_os = "linux"))]
            subscribers: Vec::new(),
        }
    }
}

/// The config file as it was last read, and when it was changed then.
struct Loaded {
    changed: Option<std::time::SystemTime>,
    cfg: Config,
}

pub(crate) struct SharedState {
    inner: Mutex<Inner>,
    /// Never locked while `inner` is.
    loaded: Mutex<Loaded>,
    wake: Condvar,
    /// Eventfd waking the socket `poll` loop when state changes.
    #[cfg(target_os = "linux")]
    sock_wake: libc::c_int,
    /// The PipeWire and Logbook watch, until [`leave`] stops it. Its callback
    /// takes `inner`, so never drop it with that locked.
    screen: Mutex<Option<WatchHandle>>,
}

#[cfg(target_os = "linux")]
impl Drop for SharedState {
    fn drop(&mut self) {
        if self.sock_wake >= 0 {
            // SAFETY: `self.sock_wake` is owned by `SharedState` and closed only once on drop.
            unsafe { libc::close(self.sock_wake) };
        }
    }
}

pub(crate) type Shared = Arc<SharedState>;

fn config_changed() -> Option<std::time::SystemTime> {
    std::fs::metadata(paths::config_file())
        .and_then(|m| m.modified())
        .ok()
}

/// The config, read again when its file changed. One that does not parse is
/// reported, and what ran before stays, but a `record = false` in it counts.
pub(crate) fn config(d: &Shared) -> Config {
    let changed = config_changed();
    let (cfg, problem) = {
        let mut l = d.loaded.lock().unwrap();
        if l.changed == changed {
            return l.cfg.clone();
        }
        l.changed = changed;
        let (cfg, problem) = Config::load();
        if problem.is_none() {
            l.cfg = cfg;
        } else {
            l.cfg.clip.record &= cfg.clip.record;
        }
        (l.cfg.clone(), problem)
    };
    if let Some(p) = &problem {
        eprintln!("concourse: {p}; keeping the last one that worked");
    }
    {
        let mut i = d.inner.lock().unwrap();
        i.config_problem = problem;
        i.record = cfg.clip.record;
        i.reindex_every = cfg.files.every.saturating_mul(60);
        i.memory_enabled = cfg.memory.enabled;
        i.memory_every = cfg.memory.every.saturating_mul(60);
    }
    d.wake.notify_all();
    publish(d);
    cfg
}

pub(crate) fn is_paused(d: &Shared) -> bool {
    let now = time::now();
    d.inner
        .lock()
        .unwrap()
        .paused_until
        .is_some_and(|t| t == 0.0 || t > now)
}

pub(crate) fn set_watcher(d: &Shared, problem: Option<String>) {
    set_problem(d, problem, |i| &mut i.watcher);
}

/// Whether copies reach the disk: `None` once one did.
pub(crate) fn set_store_problem(d: &Shared, problem: Option<String>) {
    set_problem(d, problem, |i| &mut i.store_problem);
}

fn set_problem(d: &Shared, problem: Option<String>, slot: fn(&mut Inner) -> &mut Option<String>) {
    let changed = {
        let mut i = d.inner.lock().unwrap();
        let slot = slot(&mut i);
        let changed = *slot != problem;
        *slot = problem;
        changed
    };
    if changed {
        publish(d);
    }
}

fn state(i: &Inner, now: f64) -> State {
    let recording = if !i.record {
        Recording::Off
    } else if i.paused_until.is_some_and(|t| t == 0.0 || t > now) {
        Recording::Paused
    } else if i.watcher.is_some() || i.store_problem.is_some() {
        Recording::Broken
    } else {
        Recording::On
    };
    State {
        version: concourse_core::VERSION.into(),
        recording,
        paused_until: i.paused_until.filter(|t| *t == 0.0 || *t > now),
        share: i.shares.verdict(now),
        screen: i.screen.clone(),
        clips: i.clips,
        files: i.files,
        indexed_at: i.indexed_at,
        indexing: i.indexing,
        problem: [&i.watcher, &i.store_problem]
            .into_iter()
            .filter(|_| i.record)
            .chain([&i.config_problem])
            .find_map(Clone::clone),
        index_problem: i.index_problem.clone(),
        memory_sessions: i.memory_sessions,
        memory_indexed_at: i.memory_indexed_at,
        memory_indexing: i.memory_indexing,
        memory_problem: i.memory_problem.clone(),
    }
}

fn serialize_state_line(s: &State) -> Arc<str> {
    let mut line = serde_json::to_string(s).unwrap();
    line.push('\n');
    Arc::from(line)
}

#[cfg(target_os = "linux")]
fn notify_sock_loop(d: &Shared) {
    if d.sock_wake >= 0 {
        let one = 1u64;
        // SAFETY: writing 8 bytes to non-blocking eventfd owned by `SharedState`.
        unsafe {
            libc::write(
                d.sock_wake,
                (&one as *const u64).cast::<libc::c_void>(),
                std::mem::size_of::<u64>(),
            );
        }
    }
}

/// Sends the state to every subscriber when it changed (or when the pause
/// countdown crossed a minute boundary). Never touches disk under the lock.
fn publish(d: &Shared) {
    let now = time::now();
    let changed_line: Option<Arc<str>> = {
        let mut i = d.inner.lock().unwrap();
        let s = state(&i, now);
        let pause_min = s
            .paused_until
            .filter(|t| *t > now)
            .map(|t| ((t - now) / 60.0).ceil() as u64);
        let line = serialize_state_line(&s);
        if line.as_ref() == i.last_sent.as_ref() && pause_min == i.last_pause_min {
            None
        } else {
            i.last_sent = line.clone();
            i.last_pause_min = pause_min;
            i.cached_line = line.clone();
            i.cached_gen = i.cached_gen.wrapping_add(1);
            i.cached_valid_until = next_deadline(&i, now);
            #[cfg(not(target_os = "linux"))]
            i.subscribers.retain(|tx| tx.send(line.clone()).is_ok());
            Some(line)
        }
    };
    #[cfg(target_os = "linux")]
    if changed_line.is_some() {
        notify_sock_loop(d);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = changed_line;
}

/// Returns the cached JSON state line (with trailing `\n`) and its generation,
/// avoiding re-serialization when no deadline has passed.
fn cached_state_line(d: &Shared, now: f64) -> (Arc<str>, u64) {
    let mut notify = false;
    let res = {
        let mut i = d.inner.lock().unwrap();
        if !i.cached_line.is_empty() && i.cached_valid_until.is_none_or(|t| t > now) {
            return (i.cached_line.clone(), i.cached_gen);
        }
        let s = state(&i, now);
        let pause_min = s
            .paused_until
            .filter(|t| *t > now)
            .map(|t| ((t - now) / 60.0).ceil() as u64);
        let line = serialize_state_line(&s);
        i.cached_line = line.clone();
        i.cached_valid_until = next_deadline(&i, now);
        if line.as_ref() != i.last_sent.as_ref() || pause_min != i.last_pause_min {
            i.last_sent = line.clone();
            i.last_pause_min = pause_min;
            i.cached_gen = i.cached_gen.wrapping_add(1);
            #[cfg(not(target_os = "linux"))]
            i.subscribers.retain(|tx| tx.send(line.clone()).is_ok());
            notify = true;
        }
        (line, i.cached_gen)
    };
    #[cfg(target_os = "linux")]
    if notify {
        notify_sock_loop(d);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = notify;
    res
}

pub fn run() -> i32 {
    // The index run and large copies allocate megabytes for a moment. Blocks
    // from this size up are mapped, so freeing one gives it back.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: called before any other thread starts.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
    }
    let dir = paths::runtime_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("concourse: {}: {e}", dir.display());
        return 1;
    }
    let lock = match OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths::daemon_lock())
    {
        Ok(f) => f,
        Err(e) => {
            eprintln!("concourse: {e}");
            return 1;
        }
    };
    if lock.try_lock().is_err() {
        eprintln!("concourse: a daemon is already running");
        return TAKEN;
    }
    let _ = std::fs::remove_file(paths::daemon_socket());
    let listener = match UnixListener::bind(paths::daemon_socket()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("concourse: {}: {e}", paths::daemon_socket().display());
            return 1;
        }
    };
    let changed = config_changed();
    let (cfg, problem) = Config::load();
    if let Some(p) = &problem {
        eprintln!("concourse: {p}; using the defaults");
    }
    ensure_wayland_display();
    let now = time::now();
    let indexed_at = index_time();
    let mem_meta = concourse_core::memory::read_meta(&paths::memory_meta());
    let clip_store = Store::with(paths::clip_dir(), &cfg.clip);
    clip_store.secure();
    let (clips, next_expiry) = clip_store
        .expire_and_sweep(now)
        .unwrap_or_else(|_| clip_store.summary(now));
    #[cfg(target_os = "linux")]
    let sock_wake = {
        // SAFETY: creating an owned non-blocking cloexec eventfd.
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if fd < 0 {
            eprintln!("concourse: eventfd: {}", std::io::Error::last_os_error());
            return 1;
        }
        fd
    };
    let d: Shared = Arc::new(SharedState {
        inner: Mutex::new(Inner {
            paused_until: read_pause(),
            config_problem: problem,
            record: cfg.clip.record,
            reindex_every: cfg.files.every.saturating_mul(60),
            memory_enabled: cfg.memory.enabled,
            memory_every: cfg.memory.every.saturating_mul(60),
            memory_sessions: mem_meta.sessions,
            memory_indexed_at: mem_meta.indexed_at,
            memory_problem: mem_meta.problem,
            indexed_at,
            last_scan_at: indexed_at,
            files: count_lines(&paths::files_index()),
            clips,
            next_expiry,
            ..Inner::starting(now)
        }),
        loaded: Mutex::new(Loaded { changed, cfg }),
        wake: Condvar::new(),
        #[cfg(target_os = "linux")]
        sock_wake,
        screen: Mutex::new(None),
    });
    sweep_stale_copy_tmp(&dir);
    let clip = clipboard::spawn(d.clone());
    {
        let d = d.clone();
        std::thread::spawn(move || watch_clip_dir(d));
    }
    {
        let shared = d.clone();
        let watch = screencast::watch(move |u| hear_screen(&shared, u));
        *d.screen.lock().unwrap() = Some(watch);
    }
    {
        let d = d.clone();
        std::thread::spawn(move || watch_compositor_screencast(d));
    }
    let (index_tx, index_rx) = mpsc::channel::<u64>();
    {
        let d = d.clone();
        std::thread::spawn(move || indexer(d, index_rx));
    }
    let (mem_tx, mem_rx) = mpsc::channel::<u64>();
    {
        let d = d.clone();
        std::thread::spawn(move || memory_indexer(d, mem_rx));
    }
    {
        let d = d.clone();
        let tx = index_tx.clone();
        let mtx = mem_tx.clone();
        std::thread::spawn(move || ticker(d, tx, mtx));
    }
    {
        let d = d.clone();
        std::thread::spawn(move || watch_own_binary(d));
    }
    eprintln!("concourse {}: daemon up", concourse_core::VERSION);
    #[cfg(target_os = "linux")]
    serve_loop(&d, listener, &index_tx, &mem_tx, &clip);
    #[cfg(not(target_os = "linux"))]
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let d = d.clone();
        let tx = index_tx.clone();
        let mtx = mem_tx.clone();
        let clip = clip.clone();
        std::thread::spawn(move || serve(d, stream, tx, mtx, clip));
    }
    0
}

enum ReqOutcome {
    Close,
    Subscribe(u64),
    Quit,
}

fn error_line(msg: &str) -> Arc<str> {
    let mut s = serde_json::json!({ "error": msg }).to_string();
    s.push('\n');
    Arc::from(s)
}

static STORING: AtomicUsize = AtomicUsize::new(0);

/// Held for a copy that was answered and is still being saved.
pub(crate) struct Storing(());

impl Storing {
    pub(crate) fn start() -> Self {
        STORING.fetch_add(1, Ordering::AcqRel);
        Storing(())
    }
}

impl Drop for Storing {
    fn drop(&mut self) {
        STORING.fetch_sub(1, Ordering::AcqRel);
    }
}

fn is_safe_copy_tmp(path: &std::path::Path) -> bool {
    if path.parent() != Some(paths::runtime_dir().as_path()) {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if !(name.starts_with("copy-") && name.ends_with(".tmp")) {
        return false;
    }
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

fn sweep_stale_copy_tmp(runtime_dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(runtime_dir) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name();
        let Some(name_s) = name.to_str() else {
            continue;
        };
        if (name_s.starts_with("copy-") || name_s.starts_with("owned-clip-"))
            && name_s.ends_with(".tmp")
            && entry.file_type().is_ok_and(|ft| ft.is_file())
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn read_copy_file(path: &str, unlink: bool) -> Result<Vec<u8>, String> {
    let p = std::path::Path::new(path);
    let safe_unlink = unlink && is_safe_copy_tmp(p);
    let cleanup = || {
        if safe_unlink {
            let _ = std::fs::remove_file(p);
        }
    };
    let res = (|| -> Result<Vec<u8>, String> {
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let f = opts.open(p).map_err(|e| format!("copy file: {e}"))?;
        let meta = f.metadata().map_err(|e| format!("copy file: {e}"))?;
        if !meta.file_type().is_file() {
            return Err("copy file is not a regular file".into());
        }
        if meta.len() > clipboard::MAX_BYTES as u64 {
            return Err("clipboard copy exceeds 32 MiB limit".into());
        }
        let mut data = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
        f.take(clipboard::MAX_BYTES as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|e| format!("copy file: {e}"))?;
        if data.len() > clipboard::MAX_BYTES {
            return Err("clipboard copy exceeds 32 MiB limit".into());
        }
        Ok(data)
    })();
    cleanup();
    res
}

fn handle_request_line(
    d: &Shared,
    raw: &str,
    index: &Sender<u64>,
    mem_index: &Sender<u64>,
    clip: &ClipboardHandle,
) -> (Arc<str>, ReqOutcome) {
    let req: Request = match serde_json::from_str(raw.trim()) {
        Ok(r) => r,
        Err(e) => return (error_line(&e.to_string()), ReqOutcome::Close),
    };
    // The box asks at every open, so an edited config shows on the lamp then.
    config(d);
    let now = time::now();
    let mut changed_pause = false;
    let pause_write: Option<Option<f64>> = match &req {
        Request::State | Request::Subscribe | Request::Quit => None,
        Request::Pause { secs } => {
            let until = if *secs == 0 { 0.0 } else { now + *secs as f64 };
            d.inner.lock().unwrap().paused_until = Some(until);
            changed_pause = true;
            Some(Some(until))
        }
        Request::TogglePause { secs } => {
            let mut i = d.inner.lock().unwrap();
            let currently_paused = i.paused_until.is_some_and(|t| t == 0.0 || t > now);
            let next = if currently_paused {
                None
            } else {
                Some(if *secs == 0 { 0.0 } else { now + *secs as f64 })
            };
            i.paused_until = next;
            changed_pause = true;
            Some(next)
        }
        Request::Resume => {
            d.inner.lock().unwrap().paused_until = None;
            changed_pause = true;
            Some(None)
        }
        Request::Reindex { fresh } => {
            let _ = index.send(*fresh);
            None
        }
        Request::ReindexMemory { fresh } => {
            let _ = mem_index.send(*fresh);
            None
        }
        Request::Copy { mime, data_b64 } => {
            let data = match protocol::decode_base64(data_b64) {
                Ok(b) => b,
                Err(e) => return (error_line(&e), ReqOutcome::Close),
            };
            if data.len() > clipboard::MAX_BYTES {
                return (
                    error_line("clipboard copy exceeds 32 MiB limit"),
                    ReqOutcome::Close,
                );
            }
            if let Err(e) = clip.copy(data, mime.clone()) {
                return (error_line(&e), ReqOutcome::Close);
            }
            None
        }
        Request::CopyFile { mime, path, unlink } => {
            let data = match read_copy_file(path, *unlink) {
                Ok(b) => b,
                Err(e) => return (error_line(&e), ReqOutcome::Close),
            };
            if let Err(e) = clip.copy(data, mime.clone()) {
                return (error_line(&e), ReqOutcome::Close);
            }
            None
        }
        Request::Paste { terminal } => {
            if let Err(e) = crate::paste::paste_chord(*terminal) {
                return (error_line(&e), ReqOutcome::Close);
            }
            None
        }
    };
    if let Some(until) = pause_write {
        write_pause(until);
    }
    if changed_pause {
        d.wake.notify_all();
        publish(d);
    }
    let (reply, state_gen) = cached_state_line(d, now);
    let outcome = match req {
        Request::Quit => ReqOutcome::Quit,
        Request::Subscribe => ReqOutcome::Subscribe(state_gen),
        _ => ReqOutcome::Close,
    };
    (reply, outcome)
}

#[cfg(target_os = "linux")]
struct ClientConn {
    stream: UnixStream,
    read_buf: Vec<u8>,
    write_buf: Option<Arc<str>>,
    write_off: usize,
    subscribed: bool,
    last_gen: u64,
    deadline: Option<std::time::Instant>,
}

#[cfg(target_os = "linux")]
const MAX_REQ_BYTES: usize = 64 * 1024;
#[cfg(target_os = "linux")]
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(target_os = "linux")]
fn flush_client(c: &mut ClientConn) -> Result<bool, ()> {
    while let Some(buf) = c.write_buf.as_ref() {
        let bytes = buf.as_bytes();
        if c.write_off >= bytes.len() {
            c.write_buf = None;
            c.write_off = 0;
            return Ok(true);
        }
        match c.stream.write(&bytes[c.write_off..]) {
            Ok(0) => return Err(()),
            Ok(n) => c.write_off += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
            Err(_) => return Err(()),
        }
    }
    Ok(true)
}

#[cfg(target_os = "linux")]
fn queue_subscriber_update(c: &mut ClientConn, latest_line: &Arc<str>, latest_gen: u64) -> bool {
    if c.last_gen == latest_gen || c.write_buf.is_some() {
        return true;
    }
    c.last_gen = latest_gen;
    c.write_buf = Some(latest_line.clone());
    c.write_off = 0;
    match flush_client(c) {
        Ok(true) => {
            c.deadline = None;
            true
        }
        Ok(false) => {
            c.deadline = Some(std::time::Instant::now() + CLIENT_TIMEOUT);
            true
        }
        Err(()) => false,
    }
}

#[cfg(target_os = "linux")]
fn serve_loop(
    d: &Shared,
    listener: UnixListener,
    index: &Sender<u64>,
    mem_index: &Sender<u64>,
    clip: &ClipboardHandle,
) {
    use std::os::fd::AsRawFd;

    let (work_tx, work_rx) = mpsc::sync_channel::<(UnixStream, String)>(16);
    {
        let d = d.clone();
        let index = index.clone();
        let mem_index = mem_index.clone();
        let clip = clip.clone();
        let _ = std::thread::Builder::new()
            .name("concourse-clip-ipc".into())
            .spawn(move || {
                for (mut stream, raw) in work_rx {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_write_timeout(Some(CLIENT_TIMEOUT));
                    let (reply, _) = handle_request_line(&d, &raw, &index, &mem_index, &clip);
                    let _ = stream.write_all(reply.as_bytes());
                }
            });
    }

    let _ = listener.set_nonblocking(true);
    let listener_fd = listener.as_raw_fd();
    let mut clients: Vec<ClientConn> = Vec::new();
    let mut pfds: Vec<libc::pollfd> = Vec::new();
    let mut read_tmp = [0u8; 4096];

    loop {
        pfds.clear();
        pfds.push(libc::pollfd {
            fd: listener_fd,
            events: libc::POLLIN,
            revents: 0,
        });
        pfds.push(libc::pollfd {
            fd: d.sock_wake,
            events: libc::POLLIN,
            revents: 0,
        });
        let now_inst = std::time::Instant::now();
        let mut next_dl: Option<std::time::Instant> = None;
        for c in &clients {
            if let Some(dl) = c.deadline {
                next_dl = Some(match next_dl {
                    Some(b) => b.min(dl),
                    None => dl,
                });
            }
            let mut events = libc::POLLIN;
            if c.write_buf.is_some() {
                events |= libc::POLLOUT;
            }
            pfds.push(libc::pollfd {
                fd: c.stream.as_raw_fd(),
                events,
                revents: 0,
            });
        }
        let timeout_ms = match next_dl {
            Some(dl) => dl
                .saturating_duration_since(now_inst)
                .as_millis()
                .min(i32::MAX as u128) as libc::c_int,
            None => -1,
        };
        // SAFETY: `pfds` is valid for `pfds.len()` entries.
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms) };
        if rc < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }

        // Drain state-change notifications and push updates to idle subscribers.
        let mut woke = false;
        if pfds[1].revents != 0 {
            let mut v = 0u64;
            // SAFETY: draining 8 bytes from non-blocking eventfd.
            unsafe {
                libc::read(
                    d.sock_wake,
                    (&mut v as *mut u64).cast::<libc::c_void>(),
                    std::mem::size_of::<u64>(),
                );
            }
            woke = true;
        }

        // Accept any pending incoming connections.
        if (pfds[0].revents & libc::POLLIN) != 0 {
            loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(true);
                        clients.push(ClientConn {
                            stream,
                            read_buf: Vec::new(),
                            write_buf: None,
                            write_off: 0,
                            subscribed: false,
                            last_gen: 0,
                            deadline: Some(std::time::Instant::now() + CLIENT_TIMEOUT),
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(20));
                        break;
                    }
                }
            }
        }

        // Service existing clients (only indices present in `pfds` have events).
        let polled_clients = pfds.len() - 2;
        let now_after = std::time::Instant::now();
        let mut quit_now = false;
        let mut flushed_subscriber = false;
        let mut idx = polled_clients;
        while idx > 0 {
            idx -= 1;
            let revents = pfds[idx + 2].revents;
            let mut drop_client = false;

            if (revents & libc::POLLOUT) != 0 {
                let c = &mut clients[idx];
                match flush_client(c) {
                    Ok(true) => {
                        if c.subscribed {
                            c.deadline = None;
                            flushed_subscriber = true;
                        } else {
                            drop_client = true;
                        }
                    }
                    Ok(false) => {}
                    Err(()) => drop_client = true,
                }
            }

            if !drop_client && (revents & libc::POLLIN) != 0 {
                if clients[idx].subscribed {
                    // Drain/detect peer disconnect on subscriber sockets.
                    match clients[idx].stream.read(&mut read_tmp) {
                        Ok(0) => drop_client = true,
                        Ok(_) => {}
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => drop_client = true,
                    }
                } else {
                    let mut got_line = false;
                    loop {
                        match clients[idx].stream.read(&mut read_tmp) {
                            Ok(0) => {
                                drop_client = true;
                                break;
                            }
                            Ok(n) => {
                                clients[idx].read_buf.extend_from_slice(&read_tmp[..n]);
                                if clients[idx].read_buf.contains(&b'\n') {
                                    got_line = true;
                                    break;
                                }
                                if clients[idx].read_buf.len() > MAX_REQ_BYTES {
                                    drop_client = true;
                                    break;
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(_) => {
                                drop_client = true;
                                break;
                            }
                        }
                    }
                    if got_line && !drop_client {
                        let line_end = clients[idx]
                            .read_buf
                            .iter()
                            .position(|&b| b == b'\n')
                            .unwrap_or(clients[idx].read_buf.len());
                        let raw = String::from_utf8_lossy(&clients[idx].read_buf[..line_end]);
                        let is_slow = matches!(
                            serde_json::from_str::<Request>(raw.trim()),
                            Ok(Request::Copy { .. }
                                | Request::CopyFile { .. }
                                | Request::Paste { .. })
                        );
                        if is_slow {
                            let raw_owned = raw.into_owned();
                            let client = clients.swap_remove(idx);
                            if let Err(
                                mpsc::TrySendError::Full((mut stream, _))
                                | mpsc::TrySendError::Disconnected((mut stream, _)),
                            ) = work_tx.try_send((client.stream, raw_owned))
                            {
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
                                let _ = stream.write_all(
                                    error_line("unavailable: clipboard worker busy").as_bytes(),
                                );
                            }
                            continue;
                        }
                        let (reply, outcome) = handle_request_line(d, &raw, index, mem_index, clip);
                        let c = &mut clients[idx];
                        c.read_buf.clear();
                        match outcome {
                            ReqOutcome::Quit => {
                                let _ = c.stream.set_nonblocking(false);
                                let _ =
                                    c.stream.set_write_timeout(Some(Duration::from_millis(200)));
                                let _ = c.stream.write_all(reply.as_bytes());
                                quit_now = true;
                                drop_client = true;
                            }
                            ReqOutcome::Subscribe(state_gen) => {
                                c.subscribed = true;
                                c.last_gen = state_gen;
                                c.write_buf = Some(reply);
                                c.write_off = 0;
                                match flush_client(c) {
                                    Ok(true) => c.deadline = None,
                                    Ok(false) => {
                                        c.deadline = Some(now_after + CLIENT_TIMEOUT);
                                    }
                                    Err(()) => drop_client = true,
                                }
                            }
                            ReqOutcome::Close => {
                                c.write_buf = Some(reply);
                                c.write_off = 0;
                                match flush_client(c) {
                                    Ok(true) | Err(()) => drop_client = true,
                                    Ok(false) => {
                                        c.deadline = Some(now_after + CLIENT_TIMEOUT);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if !drop_client && (revents & (libc::POLLERR | libc::POLLNVAL)) != 0 {
                drop_client = true;
            }
            if !drop_client && (revents & libc::POLLHUP) != 0 && clients[idx].write_buf.is_none() {
                drop_client = true;
            }
            if !drop_client && clients[idx].deadline.is_some_and(|dl| now_after >= dl) {
                drop_client = true;
            }
            if drop_client {
                clients.swap_remove(idx);
            }
        }

        if quit_now {
            leave(d);
        }

        if woke || flushed_subscriber {
            let (latest_line, latest_gen) = {
                let i = d.inner.lock().unwrap();
                (i.cached_line.clone(), i.cached_gen)
            };
            if latest_gen > 0 {
                let mut i = clients.len();
                while i > 0 {
                    i -= 1;
                    if clients[i].subscribed
                        && !queue_subscriber_update(&mut clients[i], &latest_line, latest_gen)
                    {
                        clients.swap_remove(i);
                    }
                }
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn serve(
    d: Shared,
    stream: UnixStream,
    index: Sender<u64>,
    mem_index: Sender<u64>,
    clip: ClipboardHandle,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let (reply, outcome) = handle_request_line(&d, &line, &index, &mem_index, &clip);
    let mut s = &stream;
    if s.write_all(reply.as_bytes()).is_err() {
        return;
    }
    match outcome {
        ReqOutcome::Quit => leave(&d),
        ReqOutcome::Subscribe(_) => {
            let (tx, rx) = mpsc::channel::<Arc<str>>();
            d.inner.lock().unwrap().subscribers.push(tx);
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            for line in rx {
                if s.write_all(line.as_bytes()).is_err() {
                    return;
                }
            }
        }
        ReqOutcome::Close => {}
    }
}

/// Stops the screen watch, so PipeWire and Logbook see their client go
/// properly, and exits. The lock is held to the end, so a second caller
/// waits here instead of exiting before the watch has stopped. The watch's
/// callback never takes it, so the join cannot deadlock.
///
/// A copy already answered for is saved first.
fn leave(d: &Shared) -> ! {
    let until = std::time::Instant::now() + Duration::from_secs(1);
    while STORING.load(Ordering::Acquire) > 0 && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut guard = d.screen.lock().unwrap();
    drop(guard.take());
    std::process::exit(0)
}

fn read_pause() -> Option<f64> {
    let t: f64 = std::fs::read_to_string(paths::pause_file())
        .ok()?
        .trim()
        .parse()
        .ok()?;
    (t == 0.0 || t > time::now()).then_some(t)
}

fn write_pause(until: Option<f64>) {
    match until {
        Some(t) => {
            let _ = std::fs::write(paths::pause_file(), format!("{t}"));
        }
        None => {
            let _ = std::fs::remove_file(paths::pause_file());
        }
    }
}

fn index_time() -> Option<f64> {
    let now = time::now();
    files::age(&paths::files_index(), now).map(|a| now - a)
}

fn count_lines(p: &std::path::Path) -> usize {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(p) else {
        return 0;
    };
    let mut buf = vec![0u8; 64 * 1024];
    let mut count = 0usize;
    loop {
        match f.read(&mut buf) {
            Ok(0) => return count,
            Ok(n) => count += buf[..n].iter().filter(|&&c| c == b'\n').count(),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return 0,
        }
    }
}

/// Under systemd the session's WAYLAND_DISPLAY may not be imported yet;
/// Hyprland's lock file names it.
fn ensure_wayland_display() {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return;
    }
    let Some(rt) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return;
    };
    let rt = std::path::PathBuf::from(rt);
    if let Ok(rd) = std::fs::read_dir(&rt) {
        let mut socks: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("wayland-") && !n.ends_with(".lock"))
            .collect();
        socks.sort();
        if let Some(s) = socks.first() {
            // SAFETY: set before any thread starts.
            unsafe { std::env::set_var("WAYLAND_DISPLAY", s) };
        }
    }
}

/// Takes one report of the PipeWire and Logbook watch, on its thread.
fn hear_screen(d: &Shared, u: WatchUpdate) {
    let said = d.inner.lock().unwrap().hear_screen(u, time::now());
    if let Some(line) = said {
        eprintln!("concourse: {line}");
    }
    d.wake.notify_all();
    publish(d);
}

impl Inner {
    /// A daemon that has not heard from PipeWire yet, so a share may run.
    fn starting(now: f64) -> Inner {
        let mut i = Inner::default();
        i.shares.live(false, false, now);
        i
    }

    /// Returns what to log: PipeWire going away, and coming back.
    fn hear_screen(&mut self, u: WatchUpdate, now: f64) -> Option<String> {
        self.shares.live(u.is_active(), u.pw_connected, now);
        let new = ScreenWatch {
            pipewire: u.pw_connected,
            sources: u.pw_sources,
            logbook: u.logbook_active,
            error: u.error,
        };
        let old = std::mem::replace(&mut self.screen, new);
        if self.screen.error.is_some() && self.screen.error != old.error {
            self.screen.problem()
        } else if self.screen.pipewire && old.error.is_some() {
            Some("PipeWire is watched for screen shares again".into())
        } else {
            None
        }
    }
}

/// Takes niri's or Roadbed's answer to whether the screen is cast.
fn hear_niri(d: &Shared, status: &bar_anchor::ScreencastStatus) {
    let active = matches!(status, bar_anchor::ScreencastStatus::Active { .. });
    let changed = d
        .inner
        .lock()
        .unwrap()
        .shares
        .set_compositor("niri", active, time::now());
    if changed {
        d.wake.notify_all();
        publish(d);
    }
}

fn is_niri_cast_event(line: &str) -> bool {
    line.trim_start()
        .strip_prefix('{')
        .map(str::trim_start)
        .and_then(|s| s.strip_prefix('"'))
        .is_some_and(|s| s.starts_with("Cast"))
}

/// What the compositor says of screen copies: PipeWire never sees a client
/// that copies the screen through a Wayland protocol.
fn watch_compositor_screencast(d: Shared) {
    let mut first = true;
    let mut logged_unsupported = false;
    let mut line = String::new();
    loop {
        match bar_anchor::screencasting() {
            Ok(bar_anchor::ScreencastStatus::EventStreamOnly { .. }) => {
                if let Some(sock) = bar_anchor::hypr::event_socket()
                    && let Ok(s) = UnixStream::connect(&sock)
                {
                    if !first {
                        // What happened while we were away is unknown.
                        d.inner.lock().unwrap().shares.unsure(time::now());
                        d.wake.notify_all();
                        publish(&d);
                    }
                    first = false;
                    let mut reader = BufReader::with_capacity(4096, s);
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                if line.starts_with("screencast>>")
                                    && d.inner
                                        .lock()
                                        .unwrap()
                                        .shares
                                        .feed(line.trim_end(), time::now())
                                {
                                    d.wake.notify_all();
                                    publish(&d);
                                }
                            }
                        }
                    }
                }
            }
            Ok(
                status @ (bar_anchor::ScreencastStatus::Active { .. }
                | bar_anchor::ScreencastStatus::Inactive),
            ) => {
                hear_niri(&d, &status);
                if let Some(sock) = bar_anchor::wm::niri_like_socket()
                    && let Ok(mut s) = UnixStream::connect(&sock)
                    && std::io::Write::write_all(&mut s, b"\"EventStream\"\n").is_ok()
                {
                    let mut reader = BufReader::with_capacity(4096, s);
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                if is_niri_cast_event(&line)
                                    && let Ok(st) = bar_anchor::screencasting()
                                {
                                    hear_niri(&d, &st);
                                }
                            }
                        }
                    }
                }
                // The stream ended. The last word stands for the 2 s until
                // the compositor is asked again, so a cast that goes on never blinks.
            }
            Ok(bar_anchor::ScreencastStatus::Unsupported { compositor, reason }) => {
                if !logged_unsupported {
                    logged_unsupported = true;
                    eprintln!(
                        "concourse: {compositor} does not report screen copies ({reason}); \
                         only PipeWire and Logbook are watched"
                    );
                }
                // Not `unsure`: asked every 30 s, that would probe for good.
                let dropped = d.inner.lock().unwrap().shares.forget_compositor();
                if dropped {
                    d.wake.notify_all();
                    publish(&d);
                }
                std::thread::sleep(Duration::from_secs(30));
                continue;
            }
            // Nothing says a cast still runs, and the compositor may be gone.
            Err(_) => hear_niri(&d, &bar_anchor::ScreencastStatus::Inactive),
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn indexer(d: Shared, rx: mpsc::Receiver<u64>) {
    #[cfg(unix)]
    // SAFETY: lowering only the indexer thread's nice priority matches old `fd` behavior.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 15);
    }
    while let Ok(fresh) = rx.recv() {
        let now = time::now();
        let idx_path = paths::files_index();
        let age = if idx_path.exists() {
            let last_scan = d.inner.lock().unwrap().last_scan_at;
            last_scan
                .map(|t| (now - t).max(0.0))
                .or_else(|| files::age(&idx_path, now))
        } else {
            None
        };
        if age.is_some_and(|a| a < fresh as f64) {
            continue;
        }
        d.inner.lock().unwrap().indexing = true;
        publish(&d);
        let started = std::time::Instant::now();
        let result = build_index(&config(&d));
        {
            let mut i = d.inner.lock().unwrap();
            i.indexing = false;
            match result {
                Ok((n, changed)) => {
                    let finished = time::now();
                    i.files = n;
                    i.last_scan_at = Some(finished);
                    if changed {
                        i.indexed_at = Some(finished);
                    }
                    eprintln!(
                        "concourse: indexed {n} paths{} in {:.1} s",
                        if changed { "" } else { " (unchanged)" },
                        started.elapsed().as_secs_f64()
                    );
                    i.index_problem = None;
                }
                Err(e) => {
                    eprintln!("concourse: file index: {e}");
                    i.index_problem = Some(e);
                }
            }
        }
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        // SAFETY: returns freed heap pages to the system; no pointers move.
        unsafe {
            libc::malloc_trim(0);
        }
        publish(&d);
        // A burst of asks (several opens) needs one run.
        while rx.try_recv().is_ok() {}
    }
}

fn build_index(cfg: &Config) -> Result<(usize, bool), String> {
    build_index_to(&cfg.files, &paths::files_index())
}

#[cfg(target_os = "linux")]
fn build_index_to(
    cfg: &concourse_core::config::Files,
    out: &std::path::Path,
) -> Result<(usize, bool), String> {
    use ignore::WalkBuilder;
    use ignore::overrides::OverrideBuilder;

    let cwd = std::env::current_dir().ok();
    let mut roots: Vec<std::path::PathBuf> = Vec::with_capacity(cfg.roots.len());
    for raw in &cfg.roots {
        let mut root = paths::expand(raw);
        if root.is_relative()
            && let Some(base) = &cwd
        {
            root = base.join(root);
        }
        if root.exists() {
            roots.push(root);
        }
    }
    if roots.is_empty() {
        return Err("no configured file roots exist".into());
    }

    // Use `build_parallel()` with 1 thread rather than serial `build()`:
    // serial `ignore::Walk` calls `skip_current_dir()` on hidden/ignored dirs
    // on another device under `same_file_system(true)`, which drops the rest
    // of the parent directory.
    let entries: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());
    // Local disks mounted under a root are walked too, each from its own
    // mount. The overrides stay the outer root's, so its excludes still hold.
    let mut walks: Vec<(std::path::PathBuf, std::path::PathBuf)> = vec![];
    for root in &roots {
        walks.push((root.clone(), root.clone()));
        if cfg.one_file_system {
            for m in files::mounts_under(root, cfg).0 {
                if !roots.contains(&m) && !walks.iter().any(|(_, w)| *w == m) {
                    walks.push((root.clone(), m));
                }
            }
        }
    }
    for (root, from) in walks {
        let mut ob = OverrideBuilder::new(&root);
        for pat in &cfg.exclude {
            if !pat.is_empty() {
                ob.add(&format!("!{pat}")).map_err(|e| e.to_string())?;
            }
        }
        let overrides = ob.build().map_err(|e| e.to_string())?;
        let mut wb = WalkBuilder::new(&from);
        wb.hidden(true)
            .ignore(true)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .parents(true)
            .require_git(false)
            .same_file_system(cfg.one_file_system)
            .follow_links(false)
            .threads(1)
            .overrides(overrides);
        let entries_ref = &entries;
        wb.build_parallel().run(|| {
            Box::new(move |result| {
                let Ok(entry) = result else {
                    return ignore::WalkState::Continue;
                };
                // The outer walk lists a mount's own folder.
                if entry.depth() == 0 {
                    return ignore::WalkState::Continue;
                }
                let Some(ft) = entry.file_type() else {
                    return ignore::WalkState::Continue;
                };
                let is_dir = ft.is_dir();
                if !(ft.is_file() || is_dir) {
                    return ignore::WalkState::Continue;
                }
                let Some(path_str) = entry.path().to_str() else {
                    return ignore::WalkState::Continue;
                };
                if path_str.bytes().any(|b| matches!(b, b'\n' | b'\r' | b'\t')) {
                    return ignore::WalkState::Continue;
                }
                let mut s = path_str.to_string();
                if is_dir && !s.ends_with('/') {
                    s.push('/');
                }
                let mtime = entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                entries_ref.lock().unwrap().push((s, mtime));
                ignore::WalkState::Continue
            })
        });
    }
    let mut entries = entries.into_inner().unwrap();
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    // A root inside another, or a folder mounted twice, is walked twice.
    entries.dedup_by(|a, b| a.0 == b.0);
    let mut iter = entries.into_iter();
    files::write_index_entries_if_changed(out, |buf| match iter.next() {
        Some((path, mtime)) => {
            buf.clear();
            buf.push_str(&path);
            Ok(Some(mtime))
        }
        None => Ok(None),
    })
    .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "linux"))]
fn build_index_to(
    _cfg: &concourse_core::config::Files,
    _out: &std::path::Path,
) -> Result<(usize, bool), String> {
    Err("native file indexer is only supported on Linux".into())
}

pub(crate) fn refresh_clips(d: &Shared, store: &Store) {
    let now = time::now();
    let (clips, next_expiry) = store.summary(now);
    {
        let mut i = d.inner.lock().unwrap();
        i.clips = clips;
        i.next_expiry = next_expiry;
    }
    d.wake.notify_all();
    publish(d);
}

#[cfg(target_os = "linux")]
fn watch_clip_dir(d: Shared) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    struct Fd(libc::c_int);
    impl Drop for Fd {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an owned file descriptor returned by inotify_init1.
            unsafe { libc::close(self.0) };
        }
    }

    let dir = paths::clip_dir();
    let store = Store::new(&dir);
    let mask = libc::IN_CLOSE_WRITE
        | libc::IN_MOVED_TO
        | libc::IN_DELETE
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF;

    loop {
        let _ = std::fs::create_dir_all(&dir);
        let Ok(cdir) = CString::new(dir.as_os_str().as_bytes()) else {
            std::thread::sleep(Duration::from_secs(5));
            refresh_clips(&d, &store);
            continue;
        };
        // SAFETY: creating an inotify fd with IN_CLOEXEC is safe.
        let raw = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
        if raw < 0 {
            std::thread::sleep(Duration::from_secs(5));
            refresh_clips(&d, &store);
            continue;
        }
        let fd = Fd(raw);
        // SAFETY: `cdir` is NUL-terminated and `fd.0` is a valid inotify fd.
        let wd = unsafe { libc::inotify_add_watch(fd.0, cdir.as_ptr(), mask) };
        if wd < 0 {
            std::thread::sleep(Duration::from_secs(5));
            refresh_clips(&d, &store);
            continue;
        }
        // Catch any update written between startup and watch registration.
        refresh_clips(&d, &store);
        let mut buf = [0u8; 4096];
        let hdr_size = std::mem::size_of::<libc::inotify_event>();
        loop {
            // SAFETY: `buf` is a valid writable byte buffer of length `buf.len()`.
            let n = unsafe { libc::read(fd.0, buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if n == 0 {
                break;
            }
            let n = n as usize;
            let mut off = 0usize;
            let mut changed = false;
            let mut rewatch = false;
            while off + hdr_size <= n {
                // SAFETY: `off + hdr_size <= n` and `read_unaligned` handles arbitrary alignment.
                let ev = unsafe {
                    std::ptr::read_unaligned(buf.as_ptr().add(off).cast::<libc::inotify_event>())
                };
                let name_start = off + hdr_size;
                let name_end = (name_start + ev.len as usize).min(n);
                if (ev.mask
                    & (libc::IN_DELETE_SELF
                        | libc::IN_MOVE_SELF
                        | libc::IN_IGNORED
                        | libc::IN_UNMOUNT))
                    != 0
                {
                    rewatch = true;
                } else if (ev.mask & libc::IN_Q_OVERFLOW) != 0 {
                    changed = true;
                } else if ev.len > 0 {
                    let raw_name = &buf[name_start..name_end];
                    let name = raw_name.split(|&b| b == 0).next().unwrap_or(&[]);
                    if name == b"index.json" {
                        changed = true;
                    }
                }
                off = name_end;
            }
            if changed {
                refresh_clips(&d, &store);
            }
            if rewatch {
                std::thread::sleep(Duration::from_millis(200));
                break;
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn watch_clip_dir(d: Shared) {
    let store = Store::new(paths::clip_dir());
    loop {
        std::thread::sleep(Duration::from_secs(5));
        refresh_clips(&d, &store);
    }
}

fn next_deadline(i: &Inner, now: f64) -> Option<f64> {
    let mut best: Option<f64> = None;
    let mut consider = |t: f64| {
        best = Some(match best {
            Some(b) => b.min(t),
            None => t,
        });
    };
    if let Some(until) = i.paused_until
        && until > now
    {
        let rem = until - now;
        let next_min = ((rem - 1e-6).max(0.0) / 60.0).floor() * 60.0;
        consider(until - next_min);
    }
    if let Some(t) = i.shares.next_transition(now) {
        consider(t);
    }
    if let Some(t) = i.next_expiry {
        consider(t);
    }
    best
}

/// Runs `concourse memory index --quiet` in a short-lived child process so the
/// resident daemon never loads SQLite or zstd into its own address space.
fn memory_indexer(d: Shared, rx: mpsc::Receiver<u64>) {
    while let Ok(fresh) = rx.recv() {
        let cfg = config(&d);
        if !cfg.memory.enabled {
            while rx.try_recv().is_ok() {}
            continue;
        }
        let meta_path = paths::memory_meta();
        let meta = concourse_core::memory::read_meta(&meta_path);
        let now = time::now();
        if let Some(at) = meta.indexed_at
            && (now - at).max(0.0) < fresh as f64
        {
            while rx.try_recv().is_ok() {}
            continue;
        }
        d.inner.lock().unwrap().memory_indexing = true;
        publish(&d);
        let exe = std::env::current_exe()
            .map(|p| {
                let s = p.display().to_string();
                s.strip_suffix(" (deleted)").unwrap_or(&s).to_string()
            })
            .unwrap_or_else(|_| "concourse".into());
        let mut cmd = proc::command(&exe);
        cmd.args(["memory", "index", "--quiet"]);
        #[cfg(unix)]
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                libc::setpriority(libc::PRIO_PROCESS, 0, 19);
                Ok(())
            });
        }
        let status = cmd.status();
        let next_meta = concourse_core::memory::read_meta(&meta_path);
        {
            let mut i = d.inner.lock().unwrap();
            i.memory_indexing = false;
            i.memory_sessions = next_meta.sessions;
            i.memory_indexed_at = next_meta.indexed_at;
            i.memory_problem = match status {
                Ok(st) if st.success() => next_meta.problem,
                Ok(st) => next_meta
                    .problem
                    .or_else(|| Some(format!("memory indexer exited {st}"))),
                Err(e) => Some(format!("memory indexer: {e}")),
            };
        }
        publish(&d);
        while rx.try_recv().is_ok() {}
    }
}

/// Sleeps until the next real state, clipboard-expiry, or periodic reindex
/// deadline instead of polling every second. Sleeps indefinitely when idle.
fn ticker(d: Shared, index_tx: Sender<u64>, mem_tx: Sender<u64>) {
    let store = Store::new(paths::clip_dir());
    let mut retry_after: Option<f64> = None;
    let (mut every_secs, mut mem_every_secs, mut mem_enabled) = {
        let g = d.inner.lock().unwrap();
        (g.reindex_every, g.memory_every, g.memory_enabled)
    };
    let start_now = time::now();
    let mut next_reindex: Option<f64> = (every_secs > 0).then_some(start_now + 60.0);
    let mut next_mem: Option<f64> = (mem_enabled && mem_every_secs > 0).then_some(start_now + 90.0);
    loop {
        let (do_expire, do_reindex, do_mem) = {
            let mut guard = d.inner.lock().unwrap();
            loop {
                let now = time::now();
                if guard.reindex_every != every_secs {
                    every_secs = guard.reindex_every;
                    next_reindex = (every_secs > 0).then_some(now + every_secs as f64);
                }
                if guard.memory_every != mem_every_secs || guard.memory_enabled != mem_enabled {
                    mem_every_secs = guard.memory_every;
                    mem_enabled = guard.memory_enabled;
                    next_mem =
                        (mem_enabled && mem_every_secs > 0).then_some(now + mem_every_secs as f64);
                }
                let expired = guard.next_expiry.is_some_and(|t| t <= now);
                let reindex_due = next_reindex.is_some_and(|t| now >= t);
                let mem_due = next_mem.is_some_and(|t| now >= t);
                if reindex_due || mem_due {
                    if reindex_due {
                        next_reindex = Some(now + every_secs as f64);
                    }
                    if mem_due {
                        next_mem = Some(now + mem_every_secs as f64);
                    }
                    break (
                        expired && retry_after.is_none_or(|r| now >= r),
                        reindex_due,
                        mem_due,
                    );
                }
                if expired && retry_after.is_none_or(|r| now >= r) {
                    break (true, false, false);
                }
                let mut next = next_deadline(&guard, now);
                for cand in [next_reindex, next_mem].into_iter().flatten() {
                    next = Some(match next {
                        Some(b) => b.min(cand),
                        None => cand,
                    });
                }
                let wait_until = match (next, retry_after) {
                    (Some(a), Some(b)) if expired => Some(a.max(b)),
                    (Some(a), _) => Some(a),
                    (None, _) => None,
                };
                match wait_until {
                    Some(t) if t <= now => {
                        if expired {
                            guard = d
                                .wake
                                .wait_timeout(guard, Duration::from_millis(50))
                                .unwrap()
                                .0;
                        } else {
                            break (false, false, false);
                        }
                    }
                    Some(t) => {
                        let dur = Duration::from_secs_f64((t - now).clamp(0.01, 24.0 * 3600.0));
                        let (g, res) = d.wake.wait_timeout(guard, dur).unwrap();
                        guard = g;
                        if res.timed_out() {
                            let after = time::now();
                            let re_due = next_reindex.is_some_and(|rt| after >= rt);
                            if re_due {
                                next_reindex = Some(after + every_secs as f64);
                            }
                            let m_due = next_mem.is_some_and(|rt| after >= rt);
                            if m_due {
                                next_mem = Some(after + mem_every_secs as f64);
                            }
                            let exp_due = guard.next_expiry.is_some_and(|e| e <= after)
                                && retry_after.is_none_or(|r| after >= r);
                            break (exp_due, re_due, m_due);
                        }
                    }
                    None => {
                        guard = d.wake.wait(guard).unwrap();
                    }
                }
            }
        };
        if do_reindex {
            let _ = index_tx.send(every_secs / 2);
        }
        if do_mem {
            let _ = mem_tx.send(mem_every_secs / 2);
        }
        if do_expire {
            let now = time::now();
            match store.expire_summary(now) {
                Ok((clips, next_expiry)) => {
                    retry_after = None;
                    {
                        let mut i = d.inner.lock().unwrap();
                        i.clips = clips;
                        i.next_expiry = next_expiry;
                    }
                    publish(&d);
                }
                Err(_) => {
                    retry_after = Some(now + 5.0);
                }
            }
        } else if !do_reindex && !do_mem {
            publish(&d);
        }
    }
}

/// Leaves when the binary is replaced (an upgrade), so the new one runs.
#[cfg(target_os = "linux")]
fn watch_own_binary(d: Shared) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    struct Fd(libc::c_int);
    impl Drop for Fd {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an owned file descriptor returned by inotify_init1.
            unsafe { libc::close(self.0) };
        }
    }

    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(parent) = exe.parent() else {
        watch_own_binary_poll(d, exe);
        return;
    };
    let Some(exe_name) = exe.file_name().map(|n| n.as_bytes().to_vec()) else {
        watch_own_binary_poll(d, exe);
        return;
    };
    let stamp = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let first = stamp(&exe);
    let check_changed = || {
        let gone = std::fs::read_link("/proc/self/exe")
            .map(|p| p.to_string_lossy().ends_with(" (deleted)"))
            .unwrap_or(false);
        gone || stamp(&exe) != first
    };
    let Ok(cdir) = CString::new(parent.as_os_str().as_bytes()) else {
        watch_own_binary_poll(d, exe);
        return;
    };
    // SAFETY: creating an inotify fd with IN_CLOEXEC is safe.
    let raw = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if raw < 0 {
        watch_own_binary_poll(d, exe);
        return;
    }
    let fd = Fd(raw);
    let mask = libc::IN_MOVED_TO
        | libc::IN_CREATE
        | libc::IN_CLOSE_WRITE
        | libc::IN_ATTRIB
        | libc::IN_DELETE
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF;
    // SAFETY: `cdir` is NUL-terminated and `fd.0` is a valid inotify fd.
    let wd = unsafe { libc::inotify_add_watch(fd.0, cdir.as_ptr(), mask) };
    if wd < 0 {
        watch_own_binary_poll(d, exe);
        return;
    }
    if check_changed() {
        eprintln!("concourse: the binary changed; leaving for the new one");
        leave(&d);
    }
    let mut buf = [0u8; 4096];
    let hdr_size = std::mem::size_of::<libc::inotify_event>();
    loop {
        // SAFETY: `buf` is a valid writable byte buffer.
        let n = unsafe { libc::read(fd.0, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            watch_own_binary_poll(d, exe);
            return;
        }
        if n == 0 {
            watch_own_binary_poll(d, exe);
            return;
        }
        let n = n as usize;
        let mut off = 0usize;
        let mut relevant = false;
        let mut lost_watch = false;
        while off + hdr_size <= n {
            // SAFETY: `off + hdr_size <= n` and `read_unaligned` handles arbitrary alignment.
            let ev = unsafe {
                std::ptr::read_unaligned(buf.as_ptr().add(off).cast::<libc::inotify_event>())
            };
            let name_start = off + hdr_size;
            let name_end = (name_start + ev.len as usize).min(n);
            if (ev.mask
                & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_IGNORED | libc::IN_UNMOUNT))
                != 0
            {
                relevant = true;
                lost_watch = true;
            } else if (ev.mask & libc::IN_Q_OVERFLOW) != 0 {
                relevant = true;
            } else if ev.len > 0 {
                let raw_name = &buf[name_start..name_end];
                let name = raw_name.split(|&b| b == 0).next().unwrap_or(&[]);
                if name == exe_name.as_slice() {
                    relevant = true;
                }
            }
            off = name_end;
        }
        if relevant && check_changed() {
            eprintln!("concourse: the binary changed; leaving for the new one");
            leave(&d);
        }
        if lost_watch {
            watch_own_binary_poll(d, exe);
            return;
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn watch_own_binary(d: Shared) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    watch_own_binary_poll(d, exe);
}

fn watch_own_binary_poll(d: Shared, exe: std::path::PathBuf) {
    let stamp = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let first = stamp(&exe);
    loop {
        std::thread::sleep(Duration::from_secs(5));
        // A replaced binary shows up as "(deleted)" on the old path.
        let gone = std::fs::read_link("/proc/self/exe")
            .map(|p| p.to_string_lossy().ends_with(" (deleted)"))
            .unwrap_or(false);
        if gone || stamp(&exe) != first {
            eprintln!("concourse: the binary changed; leaving for the new one");
            leave(&d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_lines_streams_across_buffer_boundaries() {
        let p = std::env::temp_dir().join(format!(
            "cc-lines-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&p);
        assert_eq!(count_lines(&p), 0);
        std::fs::write(&p, b"").unwrap();
        assert_eq!(count_lines(&p), 0);
        // Span multiple 64 KB reads with known newline positions.
        let mut data = vec![b'a'; 64 * 1024 * 2 + 123];
        data[0] = b'\n';
        data[64 * 1024 - 1] = b'\n';
        data[64 * 1024] = b'\n';
        data[64 * 1024 * 2] = b'\n';
        let last = data.len() - 1;
        data[last] = b'\n';
        std::fs::write(&p, &data).unwrap();
        assert_eq!(count_lines(&p), 5);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn a_starting_daemon_is_not_clear_until_pipewire_answers() {
        use concourse_core::share::Verdict;
        let mut i = Inner::starting(0.0);
        assert_eq!(state(&i, 0.0).share, Verdict::Probe);
        // Logbook answering first settles nothing.
        i.hear_screen(WatchUpdate::default(), 1.0);
        assert_eq!(state(&i, 1.0).share, Verdict::Probe);
        let up = WatchUpdate {
            pw_connected: true,
            ..Default::default()
        };
        assert_eq!(i.hear_screen(up, 2.0), None);
        assert_eq!(state(&i, 2.0).share, Verdict::Clear);
    }

    #[test]
    fn losing_pipewire_is_said_and_never_looks_clear() {
        use concourse_core::share::Verdict;
        let up = WatchUpdate {
            pw_connected: true,
            ..Default::default()
        };
        let down = |why: &str| WatchUpdate {
            error: Some(why.into()),
            ..Default::default()
        };
        let mut i = Inner::default();
        assert_eq!(i.hear_screen(up.clone(), 0.0), None);
        assert_eq!(state(&i, 0.0).share, Verdict::Clear);
        assert_eq!(state(&i, 0.0).screen.problem(), None);

        let said = i.hear_screen(down("gone"), 1.0).unwrap();
        assert!(said.contains("gone"), "{said}");
        assert_eq!(i.hear_screen(down("gone"), 2.0), None);
        let s = state(&i, 2.0);
        assert_eq!(s.share, Verdict::Probe);
        assert_eq!(s.screen.problem(), Some(said));

        assert!(i.hear_screen(up, 3.0).is_some());
        assert_eq!(state(&i, 3.0).share, Verdict::Clear);

        let cast = WatchUpdate {
            pw_connected: true,
            pw_active: true,
            pw_sources: vec!["xdph".into()],
            ..Default::default()
        };
        assert_eq!(i.hear_screen(cast, 4.0), None);
        assert_eq!(state(&i, 4.0).share, Verdict::Sharing);
    }

    #[test]
    fn next_deadline_picks_earliest_or_none_when_idle() {
        let mut i = Inner::default();
        assert_eq!(next_deadline(&i, 100.0), None);
        i.paused_until = Some(225.0);
        // 125s left => ceil 3 min => next drop to 2 min at rem=120s (t=105.0).
        assert_eq!(next_deadline(&i, 100.0), Some(105.0));
        i.next_expiry = Some(102.0);
        assert_eq!(next_deadline(&i, 100.0), Some(102.0));
        i.shares.feed("screencast>>0,0", 100.0);
        // Grace ends at 100 + 2.0 = 102.0; stop at 99.5 ends at 101.5.
        i.shares.feed("screencast>>0,0", 99.5);
        assert_eq!(next_deadline(&i, 100.0), Some(101.5));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn build_index_matches_hidden_gitignore_exclude_and_symlink_rules() {
        let base = std::env::temp_dir().join(format!(
            "cc-indexer-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        std::fs::create_dir_all(root.join("sub/node_modules/pkg")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/top")).unwrap();
        std::fs::create_dir_all(root.join("go/pkg/mod")).unwrap();
        std::fs::create_dir_all(root.join("go/src/app")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();

        std::fs::write(root.join("keep.txt"), "ok").unwrap();
        std::fs::write(root.join("sub/nested.txt"), "ok").unwrap();
        std::fs::write(root.join("sub/node_modules/pkg/skip.js"), "x").unwrap();
        std::fs::write(root.join("node_modules/top/skip.js"), "x").unwrap();
        std::fs::write(root.join("go/pkg/mod/skip.go"), "x").unwrap();
        std::fs::write(root.join("go/src/app/main.go"), "ok").unwrap();
        std::fs::write(root.join(".secret"), "no").unwrap();
        std::fs::write(root.join(".hidden/inside.txt"), "no").unwrap();
        std::fs::write(root.join(".gitignore"), "ignored.log\n").unwrap();
        std::fs::write(root.join("ignored.log"), "no").unwrap();
        std::os::unix::fs::symlink(root.join("keep.txt"), root.join("link.txt")).unwrap();

        let cfg = concourse_core::config::Files {
            roots: vec![root.display().to_string()],
            exclude: vec!["node_modules".into(), "go/pkg".into()],
            fresh: 60,
            every: 60,
            one_file_system: true,
        };
        let out = base.join("files.idx");
        let (count, changed) = build_index_to(&cfg, &out).unwrap();
        assert!(changed);
        assert_eq!(build_index_to(&cfg, &out).unwrap(), (count, false));

        let raw = std::fs::read_to_string(&out).unwrap();
        let rels: Vec<String> = raw
            .lines()
            .map(|l| {
                let p = l.split_once('\t').unwrap().1;
                p.strip_prefix(&format!("{}/", root.display()))
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert!(rels.contains(&"keep.txt".to_string()), "{rels:?}");
        assert!(rels.contains(&"sub/".to_string()), "{rels:?}");
        assert!(rels.contains(&"sub/nested.txt".to_string()), "{rels:?}");
        assert!(rels.contains(&"go/".to_string()), "{rels:?}");
        assert!(rels.contains(&"go/src/".to_string()), "{rels:?}");
        assert!(rels.contains(&"go/src/app/".to_string()), "{rels:?}");
        assert!(rels.contains(&"go/src/app/main.go".to_string()), "{rels:?}");
        assert!(!rels.iter().any(|r| r.contains("node_modules")), "{rels:?}");
        assert!(!rels.iter().any(|r| r.starts_with("go/pkg")), "{rels:?}");
        assert!(!rels.iter().any(|r| r.contains(".secret")), "{rels:?}");
        assert!(!rels.iter().any(|r| r.contains(".hidden")), "{rels:?}");
        assert!(!rels.iter().any(|r| r.contains("ignored.log")), "{rels:?}");
        assert!(!rels.iter().any(|r| r.contains("link.txt")), "{rels:?}");
        assert!(!rels.iter().any(String::is_empty), "{rels:?}");
        // Missing roots must fail instead of overwriting the index with an empty one.
        let missing_cfg = concourse_core::config::Files {
            roots: vec![base.join("does-not-exist").display().to_string()],
            exclude: vec![],
            fresh: 60,
            every: 60,
            one_file_system: true,
        };
        assert!(build_index_to(&missing_cfg, &out).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
