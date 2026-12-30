//! The commands people (and waybar, and key binds) run.

use crate::board;
use crate::daemon;
use concourse_core::clip::{Kind, Store};
use concourse_core::protocol::{BoardCmd, Recording, Request};
use concourse_core::query::Mode;
use concourse_core::share::Verdict;
use concourse_core::{paths, time};
use std::io::{BufWriter, Read, Write};

/// `concourse [toggle|open] [MODE] [--query TEXT] [--alt-tab]`.
pub fn open(args: &[String], toggle: bool) -> i32 {
    let mut mode = Mode::All;
    let mut query = String::new();
    let mut alt_tab = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--query" | "-q" => {
                i += 1;
                query = args.get(i).cloned().unwrap_or_default();
            }
            "--alt-tab" => alt_tab = true,
            // Accepted for the bar's sake; the box is always centered unless
            // it opens from a lamp.
            "--center" => {}
            w => match Mode::from_word(w) {
                Some(m) => mode = m,
                None => {
                    eprintln!("concourse: unknown mode or flag {w:?}; concourse --help lists them");
                    return 2;
                }
            },
        }
        i += 1;
    }
    let cmd = if toggle {
        BoardCmd::Toggle {
            mode,
            query,
            alt_tab,
        }
    } else {
        BoardCmd::Open { mode, query }
    };
    board::send_simple(&cmd)
}

/// `concourse --dmenu [--index] [--placeholder TEXT]`, lines on stdin.
pub fn dmenu(args: &[String]) -> i32 {
    let mut index = false;
    let mut placeholder = String::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--index" | "-i" => index = true,
            "--placeholder" | "-p" | "--prompt" => {
                i += 1;
                placeholder = args.get(i).cloned().unwrap_or_default();
            }
            a => {
                if let Some(p) = a.strip_prefix("--placeholder=") {
                    placeholder = p.into();
                }
            }
        }
        i += 1;
    }
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        eprintln!("concourse: stdin is not text");
        return 2;
    }
    let lines: Vec<&str> = input.lines().collect();
    if lines.is_empty() {
        return 1;
    }
    match board::dmenu_stream(&lines, &placeholder, index) {
        Ok(p) => match (p.index, p.line) {
            (Some(i), _) if index => {
                println!("{i}");
                0
            }
            (Some(i), _) if i < lines.len() => {
                println!("{}", lines[i]);
                0
            }
            (_, Some(l)) => {
                println!("{l}");
                0
            }
            _ => 1,
        },
        Err(e) => {
            eprintln!("concourse: {e}");
            1
        }
    }
}

/// `concourse clip ...`. A bare `concourse clip` opens the box on it.
pub fn clip(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        // The lamp's right click: pause for 30 minutes, or resume.
        Some("toggle") => report(daemon::request_toggle(1800)),
        Some("pause") => {
            let secs = match args.get(1) {
                Some(s) => match time::span(s) {
                    Some(v) if v >= 1.0 => v as u64,
                    // 0 seconds would pause until resumed.
                    Some(_) => {
                        eprintln!(
                            "concourse: a pause needs at least a second; leave the span out to pause until you resume"
                        );
                        return 2;
                    }
                    None => {
                        eprintln!("concourse: {s:?} is not a span such as 30m or 2h");
                        return 2;
                    }
                },
                None => 0,
            };
            report(daemon::request(&Request::Pause { secs }, true))
        }
        Some("resume") => report(daemon::request(&Request::Resume, true)),
        Some("ls" | "list") => {
            let store = Store::new(paths::clip_dir());
            let mut entries = store.list(time::now());
            for e in &mut entries {
                e.preview = e.shown();
            }
            if args.iter().any(|a| a == "--json") {
                println!("{}", serde_json::to_string_pretty(&entries).unwrap());
                return 0;
            }
            let now = time::now();
            let mut out = BufWriter::new(std::io::stdout().lock());
            for e in entries {
                let what = match e.kind {
                    Kind::Image => format!(
                        "[image {}]",
                        e.dims.map(|(w, h)| format!("{w}x{h}")).unwrap_or_default()
                    ),
                    Kind::Text if e.is_secret() => format!(
                        "[looks like a secret{}] {}",
                        if e.pinned { "" } else { "; forgotten soon" },
                        e.preview
                    ),
                    Kind::Text => concourse_core::text::one_line(&e.preview, 80),
                };
                let pin = if e.pinned { " (pinned)" } else { "" };
                let _ = writeln!(out, "{:>12}  {what}{pin}", time::ago(e.at, now));
            }
            let _ = out.flush();
            0
        }
        Some("clear") => match Store::new(paths::clip_dir()).clear(time::now()) {
            Ok(n) => {
                println!("forgot {}; pinned ones stay", plural(n, "entry", "entries"));
                0
            }
            Err(e) => {
                eprintln!("concourse: {e}");
                1
            }
        },
        _ => open(&["clip".to_string()], true),
    }
}

fn report(r: Result<concourse_core::protocol::State, String>) -> i32 {
    match r {
        Ok(s) => {
            println!("{}", describe_recording(&s));
            0
        }
        Err(e) => {
            eprintln!("concourse: {e}");
            1
        }
    }
}

fn describe_recording(s: &concourse_core::protocol::State) -> String {
    match s.recording {
        Recording::On => "clipboard history: recording".into(),
        Recording::Off => "clipboard history: off in the config".into(),
        Recording::Broken => format!(
            "clipboard history: not recording ({})",
            s.problem.as_deref().unwrap_or("the watcher stopped")
        ),
        Recording::Paused => match s.paused_until {
            Some(t) if t > 0.0 => format!("clipboard history: paused until {}", time::clock(t)),
            _ => "clipboard history: paused until you resume it".into(),
        },
    }
}

pub fn reindex() -> i32 {
    match daemon::request(&Request::Reindex { fresh: 0 }, true) {
        Ok(_) => {
            println!("rebuilding the file index");
            0
        }
        Err(e) => {
            eprintln!("concourse: {e}");
            1
        }
    }
}

pub fn status(json: bool) -> i32 {
    match daemon::request(&Request::State, false) {
        Ok(s) => {
            if json {
                println!("{}", serde_json::to_string_pretty(&s).unwrap());
            } else {
                let now = time::now();
                println!("concourse {}", s.version);
                println!("{}", describe_recording(&s));
                println!("  {} kept", plural(s.clips, "entry", "entries"));
                println!(
                    "screen: {}",
                    match s.share {
                        Verdict::Clear => "not shared",
                        Verdict::Probe if !s.screen.pipewire =>
                            "maybe shared (previews hide until a check passes)",
                        Verdict::Probe =>
                            "shared earlier today (previews hide until a check passes)",
                        Verdict::Sharing => "shared now (previews hidden)",
                    }
                );
                let when = s
                    .indexed_at
                    .map(|t| time::ago(t, now))
                    .unwrap_or_else(|| "never".into());
                println!(
                    "file index: {} paths, built {when}{}",
                    s.files,
                    if s.indexing { " (rebuilding now)" } else { "" }
                );
                for p in s
                    .problem
                    .iter()
                    .chain(&s.index_problem)
                    .chain(&s.screen.problem())
                {
                    println!("problem: {p}");
                }
            }
            0
        }
        Err(e) => {
            eprintln!("concourse: {e}");
            1
        }
    }
}

pub fn restart() -> i32 {
    board::quit();
    let _ = daemon::request(&Request::Quit, false);
    std::thread::sleep(std::time::Duration::from_millis(300));
    daemon::unit("restart");
    match daemon::request(&Request::State, true) {
        Ok(_) => {
            println!("restarted the daemon; the box starts again on the next open");
            0
        }
        Err(e) => {
            eprintln!("concourse: {e}");
            1
        }
    }
}

pub fn doctor() -> i32 {
    let mut bad = 0;
    let mut check = |ok: bool, what: &str, fix: &str| {
        if ok {
            println!("ok    {what}");
        } else {
            println!("fail  {what}: {fix}");
            bad += 1;
        }
    };
    let (cfg, cfg_err) = concourse_core::config::Config::load();
    check(
        cfg_err.is_none(),
        "config",
        cfg_err.as_deref().unwrap_or(""),
    );
    let vkbd_ok = crate::paste::has_virtual_keyboard().unwrap_or(false);
    let fallback_paste = ["wtype", "ydotool", "dotool"]
        .into_iter()
        .find(|p| paths::have_program(p));
    match cfg.launch.paste_backend {
        concourse_core::config::PasteBackend::Auto => {
            if vkbd_ok {
                check(true, "paste (native zwp-virtual-keyboard-v1)", "");
            } else if let Some(fb) = fallback_paste {
                check(true, &format!("paste (fallback {fb})"), "");
            } else if !cfg.clip.paste {
                println!(
                    "info  paste: disabled in config (no virtual keyboard or fallback installed)"
                );
            } else {
                check(
                    false,
                    "paste",
                    "compositor lacks zwp-virtual-keyboard-v1 and no wtype, ydotool, or dotool found",
                );
            }
        }
        concourse_core::config::PasteBackend::Builtin => {
            check(
                vkbd_ok,
                "paste (native zwp-virtual-keyboard-v1)",
                "compositor lacks zwp-virtual-keyboard-v1",
            );
        }
        concourse_core::config::PasteBackend::Wtype => {
            check(
                paths::have_program("wtype"),
                "paste (wtype)",
                "install wtype or set launch.paste_backend = \"auto\"",
            );
        }
        concourse_core::config::PasteBackend::Ydotool => {
            check(
                paths::have_program("ydotool"),
                "paste (ydotool)",
                "install ydotool or set launch.paste_backend = \"auto\"",
            );
        }
        concourse_core::config::PasteBackend::Dotool => {
            check(
                paths::have_program("dotool"),
                "paste (dotool)",
                "install dotool or set launch.paste_backend = \"auto\"",
            );
        }
    }
    for (p, why) in [
        (
            "systemd-run",
            "apps start in their own scope with systemd-run",
        ),
        ("xdg-open", "files and links open with xdg-open"),
    ] {
        check(paths::have_program(p), p, why);
    }
    match bar_anchor::compositor() {
        Some(name) => check(true, &format!("compositor IPC ({name})"), ""),
        None => check(
            false,
            "compositor IPC",
            "no Hyprland, sway, or niri socket answered",
        ),
    }
    let board = paths::sibling("concourse-board");
    check(
        board.is_absolute() && board.exists(),
        "concourse-board",
        "install it next to concourse",
    );
    let lib = [
        "/usr/lib/libgtk4-layer-shell.so",
        "/usr/lib64/libgtk4-layer-shell.so",
        "/usr/lib/x86_64-linux-gnu/libgtk4-layer-shell.so",
    ]
    .iter()
    .any(|p| std::path::Path::new(p).exists() || std::path::Path::new(&format!("{p}.0")).exists());
    check(lib, "gtk4-layer-shell", "sudo pacman -S gtk4-layer-shell");
    let clip_label = match crate::clipboard::probe_data_control() {
        Ok(Some(proto)) => format!("daemon and clipboard watcher (native {proto})"),
        _ => "daemon and clipboard watcher (native Wayland)".into(),
    };
    match daemon::request(&Request::State, false) {
        Ok(s) => {
            check(
                s.index_problem.is_none(),
                "file index",
                s.index_problem.as_deref().unwrap_or_default(),
            );
            check(
                s.recording != Recording::Broken,
                &clip_label,
                s.problem.as_deref().unwrap_or("not recording"),
            );
            let blind = s.screen.problem();
            check(
                blind.is_none(),
                "screen share watch (PipeWire)",
                &format!(
                    "{}: systemctl --user status pipewire",
                    blind.as_deref().unwrap_or_default()
                ),
            );
            if s.version != concourse_core::VERSION {
                check(
                    false,
                    "daemon version",
                    &format!(
                        "{} runs, {} installed: concourse restart",
                        s.version,
                        concourse_core::VERSION
                    ),
                );
            }
        }
        Err(e) => check(
            false,
            "daemon",
            &format!(
                "{e}: systemctl --user enable --now concourse, or waybar's concourse bar starts it"
            ),
        ),
    }
    let left: Vec<String> = cfg
        .files
        .roots
        .iter()
        .filter(|_| cfg.files.one_file_system)
        .flat_map(|r| concourse_core::files::mounts_under(&paths::expand(r), &cfg.files).1)
        .map(|p| paths::tilde(&p))
        .collect();
    if !left.is_empty() {
        println!(
            "info  not in the file index (network or removable): {}",
            left.join(", ")
        );
    }
    match concourse_core::hypr::read_binds() {
        Ok(b) => println!("info  key binds: {}", plural(b.len(), "bind", "binds")),
        Err(e) => println!("info  key binds: {e}"),
    }
    let found: Vec<&str> = bar_anchor::catalog::APPS
        .iter()
        .map(|a| a.binary)
        .filter(|b| *b != "concourse" && paths::have_program(b))
        .collect();
    println!(
        "info  Lamproom apps found: {}",
        if found.is_empty() {
            "none".into()
        } else {
            found.join(", ")
        }
    );
    i32::from(bad > 0)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
