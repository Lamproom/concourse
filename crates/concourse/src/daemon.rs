//! `concourse daemon`: the only part that always runs. It keeps
//!
//! - clipboard history: two `wl-paste --watch` children (text and images)
//!   hand each copy to `concourse __store`;
//! - the screen share watch, from PipeWire and Logbook, and from the
//!   compositor for clients that copy the screen themselves;
//! - the file index, rebuilt with `fd` when the box asks and every few
//!   minutes;
//!
//! and answers on `daemon.sock` (see `protocol`). One runs per runtime
//! folder: a second exits with 75. When its binary is replaced it exits
//! 0, and systemd (or the next `concourse bar`) starts the new one.

use bar_anchor::screencast::{self, WatchHandle, WatchUpdate};
use concourse_core::clip::Store;
use concourse_core::config::Config;
use concourse_core::proc;
use concourse_core::protocol::{Recording, Request, ScreenWatch, State};
use concourse_core::share::Shares;
use concourse_core::{files, paths, time};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Exit code when another daemon holds the lock.
const TAKEN: i32 = 75;

/// Asks the daemon; with `start`, starts one when none answers.
pub fn request(req: &Request, start: bool) -> Result<State, String> {
    let try_once = || -> Option<State> {
        let mut s = UnixStream::connect(paths::daemon_socket()).ok()?;
        let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
        writeln!(s, "{}", serde_json::to_string(req).ok()?).ok()?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).ok()?;
        serde_json::from_str(line.trim()).ok()
    };
    if let Some(s) = try_once() {
        return Ok(s);
    }
    if !start {
        return Err("the daemon is not running".into());
    }
    spawn()?;
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(50));
        if let Some(s) = try_once() {
            return Ok(s);
        }
    }
    Err("the daemon did not start; run concourse daemon to see why".into())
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
    proc::detach(&[me.display().to_string(), "daemon".into()], None).map_err(|e| e.to_string())
}

const UNIT: &str = "concourse.service";

/// Runs `systemctl --user VERB` on the unit; false when there is none (or it
/// failed), or when this is a test instance with its own runtime dir.
pub fn unit(verb: &str) -> bool {
    if std::env::var_os("CONCOURSE_RUNTIME_DIR").is_some() {
        return false;
    }
    let limit = Duration::from_secs(5);
    let load = [
        "systemctl",
        "--user",
        "show",
        "-p",
        "LoadState",
        "--value",
        UNIT,
    ];
    proc::output(&load, limit).is_ok_and(|s| s.trim() == "loaded")
        && proc::output(&["systemctl", "--user", verb, UNIT], limit).is_ok()
}

#[derive(Default)]
struct Inner {
    paused_until: Option<f64>,
    shares: Shares,
    screen: ScreenWatch,
    /// Why the clipboard watcher is down, while it is.
    watcher: Option<String>,
    config_problem: Option<String>,
    record: bool,
    indexing: bool,
    files: usize,
    indexed_at: Option<f64>,
    last_scan_at: Option<f64>,
    clips: usize,
    next_expiry: Option<f64>,
    subscribers: Vec<Sender<String>>,
    last_sent: String,
    last_pause_min: Option<u64>,
}

struct SharedState {
    inner: Mutex<Inner>,
    wake: Condvar,
    /// The PipeWire and Logbook watch, until [`leave`] stops it. Its callback
    /// takes `inner`, so never drop it with that locked.
    screen: Mutex<Option<WatchHandle>>,
}

type Shared = Arc<SharedState>;

fn state(i: &Inner, now: f64) -> State {
    let recording = if !i.record {
        Recording::Off
    } else if i.paused_until.is_some_and(|t| t == 0.0 || t > now) {
        Recording::Paused
    } else if i.watcher.is_some() {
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
        problem: i.watcher.clone().or_else(|| i.config_problem.clone()),
    }
}

/// Sends the state to every subscriber when it changed (or when the pause
/// countdown crossed a minute boundary). Never touches disk under the lock.
fn publish(d: &Shared) {
    let now = time::now();
    let mut i = d.inner.lock().unwrap();
    let s = state(&i, now);
    let pause_min = s
        .paused_until
        .filter(|t| *t > now)
        .map(|t| ((t - now) / 60.0).ceil() as u64);
    let line = serde_json::to_string(&s).unwrap();
    if line == i.last_sent && pause_min == i.last_pause_min {
        return;
    }
    i.last_sent = line.clone();
    i.last_pause_min = pause_min;
    i.subscribers.retain(|tx| tx.send(line.clone()).is_ok());
}

pub fn run() -> i32 {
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
    let (cfg, problem) = Config::load();
    if let Some(p) = &problem {
        eprintln!("concourse: {p}; using the defaults");
    }
    ensure_wayland_display();
    let now = time::now();
    let indexed_at = index_time();
    let (clips, next_expiry) = Store::new(paths::clip_dir()).summary(now);
    let d: Shared = Arc::new(SharedState {
        inner: Mutex::new(Inner {
            paused_until: read_pause(),
            config_problem: problem,
            record: cfg.clip.record,
            indexed_at,
            last_scan_at: indexed_at,
            files: count_lines(&paths::files_index()),
            clips,
            next_expiry,
            ..Inner::starting(now)
        }),
        wake: Condvar::new(),
        screen: Mutex::new(None),
    });
    if cfg.clip.record {
        for kind in ["text", "image"] {
            let d = d.clone();
            std::thread::spawn(move || watch_clipboard(d, kind));
        }
    }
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
        let cfg = cfg.clone();
        std::thread::spawn(move || indexer(d, cfg, index_rx));
    }
    if cfg.files.every > 0 {
        let tx = index_tx.clone();
        let every = Duration::from_secs(cfg.files.every * 60);
        std::thread::spawn(move || {
            // The first run waits a minute: login is busy enough.
            std::thread::sleep(Duration::from_secs(60));
            loop {
                let _ = tx.send(cfg.files.every * 60 / 2);
                std::thread::sleep(every);
            }
        });
    }
    {
        let d = d.clone();
        std::thread::spawn(move || ticker(d));
    }
    {
        let d = d.clone();
        std::thread::spawn(move || watch_own_binary(d));
    }
    eprintln!("concourse {}: daemon up", concourse_core::VERSION);
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let d = d.clone();
        let tx = index_tx.clone();
        std::thread::spawn(move || serve(d, stream, tx));
    }
    0
}

fn serve(d: Shared, stream: UnixStream, index: Sender<u64>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let req: Request = match serde_json::from_str(line.trim()) {
        Ok(r) => r,
        Err(e) => {
            let mut s = &stream;
            let _ = writeln!(s, "{}", serde_json::json!({ "error": e.to_string() }));
            return;
        }
    };
    let now = time::now();
    match &req {
        Request::State | Request::Subscribe | Request::Quit => {}
        Request::Pause { secs } => {
            let until = if *secs == 0 { 0.0 } else { now + *secs as f64 };
            write_pause(Some(until));
            d.inner.lock().unwrap().paused_until = Some(until);
            d.wake.notify_all();
        }
        Request::Resume => {
            write_pause(None);
            d.inner.lock().unwrap().paused_until = None;
            d.wake.notify_all();
        }
        Request::Reindex { fresh } => {
            let _ = index.send(*fresh);
        }
    }
    if matches!(req, Request::Pause { .. } | Request::Resume) {
        publish(&d);
    }
    let reply = serde_json::to_string(&state(&d.inner.lock().unwrap(), now)).unwrap();
    let mut s = &stream;
    if writeln!(s, "{reply}").is_err() {
        return;
    }
    match req {
        Request::Quit => leave(&d),
        Request::Subscribe => {
            let (tx, rx) = mpsc::channel();
            d.inner.lock().unwrap().subscribers.push(tx);
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            for line in rx {
                if writeln!(s, "{line}").is_err() {
                    return;
                }
            }
        }
        _ => {}
    }
}

/// Stops the screen watch, so PipeWire and Logbook see their client go
/// properly, and exits. The lock is held to the end, so a second caller
/// waits here instead of exiting before the watch has stopped. The watch's
/// callback never takes it, so the join cannot deadlock.
fn leave(d: &Shared) -> ! {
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

/// Keeps one `wl-paste --type KIND --watch concourse __store` running.
fn watch_clipboard(d: Shared, kind: &'static str) {
    let me = std::env::current_exe().unwrap_or_else(|_| "concourse".into());
    let mut backoff = 1;
    loop {
        let start = std::time::Instant::now();
        let mut c = Command::new(paths::program("wl-paste"));
        c.args(["--type", kind, "--watch"])
            .arg(&me)
            .arg("__store")
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        // Die with the daemon.
        unsafe {
            c.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let why = match c.spawn() {
            Ok(mut child) => {
                if d.inner.lock().unwrap().watcher.take().is_some() {
                    publish(&d);
                }
                match child.wait() {
                    Ok(s) => format!("wl-paste ({kind}) exited ({s})"),
                    Err(e) => format!("wl-paste ({kind}): {e}"),
                }
            }
            Err(e) => format!("wl-paste: {e}"),
        };
        eprintln!("concourse: {why}");
        d.inner.lock().unwrap().watcher = Some(why);
        publish(&d);
        if start.elapsed() > Duration::from_secs(60) {
            backoff = 1;
        }
        std::thread::sleep(Duration::from_secs(backoff));
        backoff = (backoff * 2).min(30);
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

/// Takes niri's answer to whether the screen is cast.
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

/// What the compositor says of screen copies: PipeWire never sees a client
/// that copies the screen through a Wayland protocol.
fn watch_compositor_screencast(d: Shared) {
    let mut first = true;
    let mut logged_unsupported = false;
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
                    for line in BufReader::new(s).lines() {
                        let Ok(line) = line else { break };
                        if d.inner.lock().unwrap().shares.feed(&line, time::now()) {
                            d.wake.notify_all();
                            publish(&d);
                        }
                    }
                }
            }
            Ok(
                status @ (bar_anchor::ScreencastStatus::Active { .. }
                | bar_anchor::ScreencastStatus::Inactive),
            ) => {
                hear_niri(&d, &status);
                if let Some(sock) = bar_anchor::niri::socket()
                    && let Ok(mut s) = UnixStream::connect(&sock)
                    && std::io::Write::write_all(&mut s, b"\"EventStream\"\n").is_ok()
                {
                    for line in BufReader::new(s).lines() {
                        let Ok(line) = line else { break };
                        if line.contains("Cast")
                            && let Ok(st) = bar_anchor::screencasting()
                        {
                            hear_niri(&d, &st);
                        }
                    }
                }
                // The stream ended. The last word stands for the 2 s until
                // niri is asked again, so a cast that goes on never blinks.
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
            // Nothing says a niri cast still runs, and niri may be gone.
            Err(_) => hear_niri(&d, &bar_anchor::ScreencastStatus::Inactive),
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn indexer(d: Shared, cfg: Config, rx: mpsc::Receiver<u64>) {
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
        let result = build_index(&cfg);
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
                }
                Err(e) => eprintln!("concourse: file index: {e}"),
            }
        }
        publish(&d);
        // A burst of asks (several opens) needs one run.
        while rx.try_recv().is_ok() {}
    }
}

fn build_index(cfg: &Config) -> Result<(usize, bool), String> {
    let mut args = files::fd_args(&cfg.files);
    args.insert(0, "2".into());
    args.insert(0, "--threads".into());
    let mut c = Command::new(paths::program("fd"));
    c.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    unsafe {
        c.pre_exec(|| {
            libc::setpriority(libc::PRIO_PROCESS, 0, 15);
            Ok(())
        });
    }
    let mut child = c.spawn().map_err(|e| format!("fd: {e}"))?;
    let out = child.stdout.take().unwrap();
    let lines = BufReader::new(out).lines().map_while(Result::ok);
    let res =
        files::write_index_if_changed(&paths::files_index(), lines).map_err(|e| e.to_string())?;
    let _ = child.wait();
    Ok(res)
}

fn refresh_clips(d: &Shared, store: &Store) {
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

/// Sleeps until the next real state or clipboard-expiry deadline instead of
/// polling every second. Sleeps indefinitely when idle.
fn ticker(d: Shared) {
    let store = Store::new(paths::clip_dir());
    let mut retry_after: Option<f64> = None;
    loop {
        let do_expire = {
            let mut guard = d.inner.lock().unwrap();
            loop {
                let now = time::now();
                let expired = guard.next_expiry.is_some_and(|t| t <= now);
                if expired && retry_after.is_none_or(|r| now >= r) {
                    break true;
                }
                let next = next_deadline(&guard, now);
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
                            break false;
                        }
                    }
                    Some(t) => {
                        let dur = Duration::from_secs_f64((t - now).clamp(0.01, 24.0 * 3600.0));
                        let (g, res) = d.wake.wait_timeout(guard, dur).unwrap();
                        guard = g;
                        if res.timed_out() {
                            let after = time::now();
                            break guard.next_expiry.is_some_and(|e| e <= after)
                                && retry_after.is_none_or(|r| after >= r);
                        }
                    }
                    None => {
                        guard = d.wake.wait(guard).unwrap();
                    }
                }
            }
        };
        if do_expire {
            let now = time::now();
            match store.expire(now) {
                Ok(()) => {
                    retry_after = None;
                    refresh_clips(&d, &store);
                }
                Err(_) => {
                    retry_after = Some(now + 5.0);
                }
            }
        } else {
            publish(&d);
        }
    }
}

/// Leaves when the binary is replaced (an upgrade), so the new one runs.
fn watch_own_binary(d: Shared) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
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
}
