//! Doing what a row says: starting apps in their own scope, the terminal,
//! the clipboard and pasting, Hyprland dispatches.

use concourse_core::config::Config;
use concourse_core::hypr::Client;
use concourse_core::paths;
use concourse_core::proc;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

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

/// Puts `data` on the clipboard with wl-copy. wl-copy stays behind to serve
/// it; this returns once it has the data.
pub fn copy(data: &[u8], mime: Option<&str>) -> Result<(), String> {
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
    if !paths::have_program("wtype") {
        return Err("pasting needs wtype; it is on the clipboard".into());
    }
    let term = cfg
        .launch
        .terminal_classes
        .iter()
        .any(|c| c.eq_ignore_ascii_case(class));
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

/// A Hyprland dispatch (a Lua expression).
pub fn dispatch(expr: &str) -> Result<(), String> {
    bar_anchor::dispatch_bind(expr).map_err(|e| e.to_string())
}

/// Ends the compositor's session, and everything in it.
pub fn exit_session(force: bool) -> Result<(), String> {
    if std::env::var_os("LAMPROOM_SESSION_ID").is_some_and(|v| !v.is_empty())
        && Path::new("/usr/bin/lamproom-session").is_file()
    {
        let mut argv = vec![
            "/usr/bin/lamproom-session".to_owned(),
            "stop".to_owned(),
            "--action".to_owned(),
            "logout".to_owned(),
            "--flush".to_owned(),
        ];
        if force {
            argv.push("--force".to_owned());
        }
        return proc::detach(&argv, None).map_err(|e| format!("lamproom-session: {e}"));
    }
    bar_anchor::wm::exit_session().map_err(|e| e.to_string())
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
