//! Doing what a row says: starting apps in their own scope, the terminal,
//! the clipboard and pasting, Hyprland dispatches.

use concourse_core::config::Config;
use concourse_core::paths;
use concourse_core::proc;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
    let out = bar_anchor::hypr::query(&format!("dispatch {expr}")).map_err(|e| format!("{e:#}"))?;
    let out = out.trim();
    if out.is_empty() || out == "ok" {
        Ok(())
    } else {
        Err(format!("Hyprland: {out}"))
    }
}
