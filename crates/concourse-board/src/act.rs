//! Doing what a row says: starting apps in their own scope, the terminal,
//! the clipboard and pasting, Hyprland dispatches.

use concourse_core::config::{Config, PasteBackend};
use concourse_core::hypr::Client;
use concourse_core::item::{Action, Leave};
use concourse_core::paths;
use concourse_core::power;
use concourse_core::proc;
use concourse_core::protocol::{self, Request, State};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const INLINE_COPY_MAX: usize = 32 * 1024;
const MAX_COPY_BYTES: usize = 32 * 1024 * 1024;
static COPY_SEQ: AtomicU64 = AtomicU64::new(0);

enum DaemonErr {
    ConnectFailed(String),
    IoFailed(String),
    Rejected(String),
}

impl DaemonErr {
    fn can_fallback_paste(&self) -> bool {
        match self {
            DaemonErr::ConnectFailed(_) => true,
            DaemonErr::Rejected(msg) => msg.starts_with("unavailable:"),
            DaemonErr::IoFailed(_) => false,
        }
    }

    fn into_string(self) -> String {
        match self {
            DaemonErr::ConnectFailed(s) | DaemonErr::IoFailed(s) | DaemonErr::Rejected(s) => s,
        }
    }
}

fn daemon_request(req: &Request, wait: Duration) -> Result<State, DaemonErr> {
    let mut s = UnixStream::connect(paths::daemon_socket())
        .map_err(|e| DaemonErr::ConnectFailed(format!("daemon unavailable: {e}")))?;
    let _ = s.set_write_timeout(Some(wait));
    let _ = s.set_read_timeout(Some(wait));
    let mut buf = serde_json::to_vec(req).map_err(|e| DaemonErr::ConnectFailed(e.to_string()))?;
    buf.push(b'\n');
    s.write_all(&buf)
        .map_err(|e| DaemonErr::IoFailed(format!("daemon write failed: {e}")))?;
    let mut line = String::new();
    BufReader::new(s)
        .read_line(&mut line)
        .map_err(|e| DaemonErr::IoFailed(format!("daemon reply failed: {e}")))?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(DaemonErr::IoFailed(
            "the daemon closed the connection".into(),
        ));
    }
    if let Ok(state) = serde_json::from_str::<State>(trimmed) {
        return Ok(state);
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Some(msg) = val.get("error").and_then(|v| v.as_str())
    {
        return Err(DaemonErr::Rejected(msg.to_string()));
    }
    Err(DaemonErr::IoFailed("invalid daemon reply".into()))
}

/// `argv` in its own systemd scope (when the config asks), so the app is
/// not the box's child and the OOM killer sees it alone.
pub fn launch(
    cfg: &Config,
    argv: &[String],
    terminal: bool,
    dir: Option<&Path>,
) -> Result<(), String> {
    if argv.is_empty() {
        return Err("this entry has nothing to run".into());
    }
    let mut full: Vec<String> = vec![];
    if terminal {
        full.extend(cfg.launch.terminal.iter().cloned());
    }
    full.extend(argv.iter().cloned());
    detach_scoped(cfg, full, dir)
}

fn detach_scoped(cfg: &Config, mut argv: Vec<String>, dir: Option<&Path>) -> Result<(), String> {
    if let Some(d) = dir
        && !d.is_dir()
    {
        return Err(format!("{}: folder does not exist", d.display()));
    }
    // systemd-run only looks on PATH, and nobody sees it fail.
    if let Some(prog) = argv.first_mut() {
        *prog = paths::program(prog).display().to_string();
    }
    let argv = if cfg.launch.scope && paths::have_program("systemd-run") {
        let mut s: Vec<String> = [
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--expand-environment=no",
            "--slice=app.slice",
            "--",
        ]
        .iter()
        .map(|a| a.to_string())
        .collect();
        s.extend(argv);
        s
    } else {
        argv
    };
    proc::detach(&argv, dir).map_err(|e| format!("{}: {e}", argv[0]))
}

/// A shell line in the terminal, held open after it ends so its output can
/// be read; an empty line opens a shell in `dir`.
pub fn terminal(cfg: &Config, line: &str, dir: Option<&Path>) -> Result<(), String> {
    let dir: PathBuf = dir.map(Path::to_path_buf).unwrap_or_else(paths::home);
    let mut argv: Vec<String> = cfg.launch.terminal.clone();
    if !line.trim().is_empty() {
        argv.extend([
            "sh".into(),
            "-c".into(),
            format!("{line}\nprintf '\\n[exit %s] Enter closes this window' \"$?\"; read _"),
        ]);
    }
    detach_scoped(cfg, argv, Some(&dir))
}

/// Puts `data` on the clipboard through the daemon's native Wayland data
/// source, falling back to `wl-copy` if the daemon is unreachable or fails.
pub fn copy(data: &[u8], mime: Option<&str>) -> Result<(), String> {
    let daemon_res = if data.len() <= INLINE_COPY_MAX {
        daemon_request(
            &Request::Copy {
                mime: mime.map(str::to_owned),
                data_b64: protocol::encode_base64(data),
            },
            Duration::from_secs(2),
        )
        .map(|_| ())
        .map_err(DaemonErr::into_string)
    } else if data.len() <= MAX_COPY_BYTES {
        copy_via_file(data, mime)
    } else {
        Err("clipboard copy exceeds 32 MiB limit".into())
    };
    match daemon_res {
        Ok(()) => Ok(()),
        Err(_) if paths::have_program("wl-copy") => copy_wl_copy(data, mime),
        Err(e) => Err(e),
    }
}

fn copy_via_file(data: &[u8], mime: Option<&str>) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;

    let dir = paths::runtime_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("copy temp dir: {e}"))?;
    let seq = COPY_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("copy-{}-{seq}.tmp", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("copy temp file: {e}"))?;
    if let Err(e) = f.write_all(data) {
        drop(f);
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("copy temp file: {e}"));
    }
    drop(f);
    let res = daemon_request(
        &Request::CopyFile {
            mime: mime.map(str::to_owned),
            path: tmp.display().to_string(),
            unlink: true,
        },
        Duration::from_secs(3),
    )
    .map(|_| ())
    .map_err(DaemonErr::into_string);
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

fn copy_wl_copy(data: &[u8], mime: Option<&str>) -> Result<(), String> {
    let mut c = Command::new(paths::program("wl-copy"));
    if let Some(m) = mime {
        c.args(["--type", m]);
    }
    let mut child = c
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("wl-copy: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(data).map_err(|e| format!("wl-copy: {e}"))?;
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Presses the paste keys in the focused window: Ctrl+Shift+V in a
/// terminal, Ctrl+V elsewhere.
pub fn paste(cfg: &Config, class: &str) -> Result<(), String> {
    let term = cfg
        .launch
        .terminal_classes
        .iter()
        .any(|c| c.eq_ignore_ascii_case(class));
    match cfg.launch.paste_backend {
        PasteBackend::Builtin => paste_builtin(term).map_err(DaemonErr::into_string),
        PasteBackend::Wtype => paste_wtype(term),
        PasteBackend::Ydotool => paste_ydotool(term),
        PasteBackend::Dotool => paste_dotool(term),
        PasteBackend::Auto => match paste_builtin(term) {
            Ok(()) => Ok(()),
            Err(err) if !err.can_fallback_paste() => Err(err.into_string()),
            Err(_) if paths::have_program("wtype") => paste_wtype(term),
            Err(_) if paths::have_program("ydotool") => paste_ydotool(term),
            Err(_) if paths::have_program("dotool") => paste_dotool(term),
            Err(_) => Err("pasting is unavailable (no virtual keyboard, wtype, ydotool, or dotool); it is on the clipboard".into()),
        },
    }
}

fn paste_builtin(term: bool) -> Result<(), DaemonErr> {
    daemon_request(&Request::Paste { terminal: term }, Duration::from_secs(3)).map(|_| ())
}

fn paste_wtype(term: bool) -> Result<(), String> {
    if !paths::have_program("wtype") {
        return Err("pasting needs wtype; it is on the clipboard".into());
    }
    let mut argv: Vec<String> = vec![
        paths::program("wtype").display().to_string(),
        "-M".into(),
        "ctrl".into(),
    ];
    if term {
        argv.extend(["-M".into(), "shift".into()]);
    }
    argv.extend(["-k".into(), "v".into()]);
    if term {
        argv.extend(["-m".into(), "shift".into()]);
    }
    argv.extend(["-m".into(), "ctrl".into()]);
    proc::detach(&argv, None).map_err(|e| format!("wtype: {e}"))
}

fn paste_ydotool(term: bool) -> Result<(), String> {
    if !paths::have_program("ydotool") {
        return Err("pasting needs ydotool; it is on the clipboard".into());
    }
    let mut argv: Vec<String> = vec![
        paths::program("ydotool").display().to_string(),
        "key".into(),
        "29:1".into(),
    ];
    if term {
        argv.push("42:1".into());
    }
    argv.extend(["47:1".into(), "47:0".into()]);
    if term {
        argv.push("42:0".into());
    }
    argv.push("29:0".into());
    proc::detach(&argv, None).map_err(|e| format!("ydotool: {e}"))
}

fn paste_dotool(term: bool) -> Result<(), String> {
    if !paths::have_program("dotool") {
        return Err("pasting needs dotool; it is on the clipboard".into());
    }
    let mut child = Command::new(paths::program("dotool"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("dotool: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let cmd = if term {
            b"key ctrl+shift+v\n".as_slice()
        } else {
            b"key ctrl+v\n".as_slice()
        };
        stdin.write_all(cmd).map_err(|e| format!("dotool: {e}"))?;
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Sets the default application for `mime` via `lamproom defaults set`, returning
/// `Ok(Some(warning))` when warnings are printed to stderr.
pub fn set_default_app(mime: &str, desktop_id: &str) -> Result<Option<String>, String> {
    let prog = paths::program("lamproom");
    if !prog.exists() {
        return Err("lamproom is not installed".into());
    }
    let prog_s = prog.display().to_string();
    match proc::output_split(
        &[&prog_s, "defaults", "set", mime, desktop_id],
        Duration::from_secs(5),
    ) {
        Ok((_out, err)) => {
            let w = concourse_core::text::one_line(&err, 220);
            Ok((!w.is_empty()).then_some(w))
        }
        Err(e) => Err(concourse_core::text::one_line(&e, 220)),
    }
}

/// A Hyprland dispatch (a Lua expression).
pub fn dispatch(expr: &str) -> Result<(), String> {
    bar_anchor::dispatch_bind(expr).map_err(|e| e.to_string())
}

/// Suspends, or ends the session. Asks `lamproom-session` first what would be
/// cut off now: something the box had not `shown` comes back as the action to
/// ask about, and nothing happens yet.
pub fn leave(how: Leave, shown: &[String]) -> Result<Option<Action>, String> {
    let installed = paths::have_program("lamproom-session");
    let session = paths::program("lamproom-session").display().to_string();
    let mut force = false;
    if installed {
        let now = crate::sources::preflight(how);
        let ask = match &now {
            Some(p) => p.unseen(how, shown),
            None => power::unanswered(how, shown),
        };
        if ask.is_some() {
            return Ok(ask);
        }
        force = now.is_some_and(|p| p.needs_force());
    }
    let managed = std::env::var_os("LAMPROOM_SESSION_ID").is_some_and(|v| !v.is_empty());
    let argv: Vec<&str> = if installed && managed {
        let mut v = vec![session.as_str(), "stop", "--action", how.name(), "--flush"];
        if force {
            v.push("--force");
        }
        v
    } else if how == Leave::Logout {
        return bar_anchor::wm::exit_session()
            .map(|()| None)
            .map_err(|e| e.to_string());
    } else {
        vec!["systemctl", how.name()]
    };
    proc::output(&argv, Duration::from_secs(60)).map(|_| None)
}

/// Says a failure that came after the box had closed.
pub fn notify(what: &str) {
    eprintln!("concourse-board: {what}");
    let argv = ["notify-send", "-a", "Concourse", "Concourse", what].map(String::from);
    let _ = proc::detach(&argv, None);
}

pub fn focus_window(id: &str) -> Result<(), String> {
    bar_anchor::focus(&bar_anchor::WindowTarget::Id(id.to_owned())).map_err(|e| e.to_string())
}

pub fn close_window(id: &str) -> Result<(), String> {
    bar_anchor::close(&bar_anchor::WindowTarget::Id(id.to_owned())).map_err(|e| e.to_string())
}

pub fn bring_window(id: &str, workspace: i64) -> Result<(), String> {
    bar_anchor::move_window(
        &bar_anchor::WindowTarget::Id(id.to_owned()),
        &bar_anchor::WorkspaceRef::Id(workspace),
        true,
    )
    .map_err(|e| e.to_string())
}

pub fn switch_workspace(workspace: i64) -> Result<(), String> {
    bar_anchor::switch_workspace(&bar_anchor::WorkspaceRef::Id(workspace))
        .map_err(|e| e.to_string())
}

/// Whether `class` is a window where pasting sends text straight into an agent
/// or terminal prompt.
pub fn is_agent_window(cfg: &Config, class: &str) -> bool {
    class.eq_ignore_ascii_case("com.t3tools.T3Code")
        || cfg
            .launch
            .terminal_classes
            .iter()
            .any(|c| c.eq_ignore_ascii_case(class))
}

/// Opens `path` (optionally jumping to 1-based `line`) in the running Neovide
/// instance (preferring `workspace`), reusing its embedded `nvim` RPC socket.
/// Falls back to spawning `neovide` on `workspace` or the configured editor in
/// a terminal.
pub fn open_editor(
    cfg: &Config,
    windows: &[Client],
    path: &Path,
    line: Option<usize>,
    workspace: Option<i64>,
) -> Result<(), String> {
    let neovide = windows
        .iter()
        .find(|c| {
            c.class.eq_ignore_ascii_case("neovide")
                && workspace.is_none_or(|ws| c.workspace.id == ws)
        })
        .or_else(|| {
            windows
                .iter()
                .find(|c| c.class.eq_ignore_ascii_case("neovide"))
        });
    let path_s = path.display().to_string();
    let plus = line.map(|l| format!("+{l}"));

    if let Some(client) = neovide
        && let Some(sock) = find_nvim_socket(client.pid)
    {
        let sock_s = sock.display().to_string();
        let mut argv = vec!["nvim", "--server", sock_s.as_str(), "--remote-silent"];
        if let Some(p) = plus.as_deref() {
            argv.push(p);
        }
        argv.push(path_s.as_str());
        if proc::output(&argv, Duration::from_secs(3)).is_ok() {
            let _ = focus_window(&client.address);
            return Ok(());
        }
    }

    if let Some(ws) = workspace {
        let _ = switch_workspace(ws);
    }
    if paths::have_program("neovide") {
        let mut argv = vec!["neovide".to_string(), "--no-fork".to_string()];
        if let Some(p) = plus {
            argv.extend(["--".into(), p, path_s]);
        } else {
            argv.push(path_s);
        }
        return launch(cfg, &argv, false, path.parent());
    }
    let quoted = concourse_core::rows::shell_quote(&path_s);
    let line_cmd = match plus {
        Some(p) => format!("{} {p} {quoted}", cfg.repos.editor),
        None => format!("{} {quoted}", cfg.repos.editor),
    };
    terminal(cfg, &line_cmd, path.parent())
}

fn find_nvim_socket(root_pid: i64) -> Option<PathBuf> {
    if root_pid <= 0 {
        return None;
    }
    let rt = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)?;
    let mut stack = vec![root_pid];
    let mut seen = vec![];
    while let Some(pid) = stack.pop() {
        if seen.contains(&pid) {
            continue;
        }
        seen.push(pid);
        let sock = rt.join(format!("nvim.{pid}.0"));
        if sock.exists() {
            return Some(sock);
        }
        if let Ok(rd) = std::fs::read_dir(format!("/proc/{pid}/task")) {
            for t in rd.flatten() {
                if let Ok(s) = std::fs::read_to_string(t.path().join("children")) {
                    stack.extend(s.split_whitespace().filter_map(|k| k.parse::<i64>().ok()));
                }
            }
        }
    }
    None
}
