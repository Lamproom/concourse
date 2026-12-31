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

/// `concourse memory [index|search|stats|--window] ...`.
pub fn memory(args: &[String]) -> i32 {
    use concourse_core::memory::{self, MemoryQuery, MemorySource};
    match args.first().map(String::as_str) {
        Some("index") => {
            let full = args.iter().any(|a| a == "--full");
            let quiet = args.iter().any(|a| a == "--quiet");
            let (cfg, _) = concourse_core::config::Config::load();
            if !cfg.memory.enabled {
                if !quiet {
                    println!("memory index is disabled in config");
                }
                return 0;
            }
            let rt = paths::runtime_dir();
            let _ = std::fs::create_dir_all(&rt);
            let Ok(lock) = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(paths::memory_lock())
            else {
                eprintln!("concourse: cannot open memory lock");
                return 1;
            };
            if lock.try_lock().is_err() {
                if !quiet {
                    println!("memory index is already running");
                }
                return 0;
            }
            match memory::index(&cfg.memory, full) {
                Ok(s) => {
                    if !quiet {
                        println!(
                            "indexed {} sessions ({} messages): {} files updated, {} skipped, {} pruned, {} T3 rows in {} ms",
                            s.sessions,
                            s.messages,
                            s.files_indexed,
                            s.files_skipped,
                            s.files_pruned,
                            s.t3_rows_indexed,
                            s.elapsed_ms
                        );
                    }
                    0
                }
                Err(e) => {
                    let prev = memory::read_meta(&paths::memory_meta());
                    let _ = memory::write_meta(
                        &paths::memory_meta(),
                        &memory::MemoryMeta {
                            problem: Some(e.clone()),
                            ..prev
                        },
                    );
                    eprintln!("concourse memory: {e}");
                    1
                }
            }
        }
        Some("search") => {
            let mut terms = Vec::new();
            let mut source = MemorySource::All;
            let mut project: Option<String> = None;
            let mut limit = 20usize;
            let mut json_out = false;
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--source" | "-s" => {
                        i += 1;
                        if let Some(w) = args.get(i) {
                            match MemorySource::from_word(w) {
                                Some(s) => source = s,
                                None => {
                                    eprintln!("concourse: unknown memory source {w:?}");
                                    return 2;
                                }
                            }
                        }
                    }
                    "--project" | "-p" => {
                        i += 1;
                        project = args.get(i).cloned();
                    }
                    "--limit" | "-n" => {
                        i += 1;
                        if let Some(v) = args.get(i).and_then(|s| s.parse::<usize>().ok()) {
                            limit = v.clamp(1, 200);
                        }
                    }
                    "--json" => json_out = true,
                    other => terms.push(other.to_string()),
                }
                i += 1;
            }
            let now = time::now();
            let mq = MemoryQuery::parse(&terms.join(" "), now);
            let started = std::time::Instant::now();
            let hits = memory::search(
                &paths::memory_db(),
                &mq,
                source,
                project.as_deref(),
                now,
                limit,
            );
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
            if json_out {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "elapsed_ms": elapsed_ms,
                        "hits": hits,
                    }))
                    .unwrap()
                );
                return 0;
            }
            let mut out = BufWriter::new(std::io::stdout().lock());
            let _ = writeln!(out, "{} hit(s) in {:.1} ms", hits.len(), elapsed_ms);
            for h in hits {
                let snip = concourse_core::text::one_line(&memory::strip_markers(&h.snippet), 96);
                let _ = writeln!(
                    out,
                    "[{:<11}] {:<18} {:>6}  {}  --  {}",
                    memory::source_badge(&h.kind),
                    concourse_core::text::one_line(&h.project, 18),
                    time::short_ago(h.ts, now),
                    concourse_core::text::one_line(&h.title, 48),
                    snip
                );
            }
            let _ = out.flush();
            0
        }
        Some("stats") => {
            let st = memory::stats(&paths::memory_db());
            if args.iter().any(|a| a == "--json") {
                println!("{}", serde_json::to_string_pretty(&st).unwrap());
                return 0;
            }
            let now = time::now();
            let when = st
                .indexed_at
                .map(|t| time::ago(t, now))
                .unwrap_or_else(|| "never".into());
            println!(
                "memory index: {} sessions, {} messages, updated {when}",
                st.sessions, st.messages
            );
            for (k, c) in &st.by_kind {
                println!("  {:<12} {c}", k);
            }
            if !st.projects.is_empty() {
                println!("top projects:");
                for (p, c) in st.projects.iter().take(10) {
                    println!("  {:<24} {c}", p);
                }
            }
            0
        }
        Some("--window" | "window") => {
            let mut query = String::new();
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--query" | "-q" => {
                        i += 1;
                        query = args.get(i).cloned().unwrap_or_default();
                    }
                    _ => {}
                }
                i += 1;
            }
            let board_bin = paths::sibling("concourse-board").display().to_string();
            let mut argv = vec![
                board_bin,
                "--window".into(),
                "--mode".into(),
                "memory".into(),
            ];
            if !query.is_empty() {
                argv.extend(["--query".into(), query]);
            }
            match concourse_core::proc::detach(&argv, None) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("concourse: {e}");
                    1
                }
            }
        }
        _ => {
            let mut fwd = vec!["memory".to_string()];
            fwd.extend_from_slice(args);
            open(&fwd, true)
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
                let mem_when = s
                    .memory_indexed_at
                    .map(|t| time::ago(t, now))
                    .unwrap_or_else(|| "never".into());
                println!(
                    "memory index: {} sessions, built {mem_when}{}",
                    s.memory_sessions,
                    if s.memory_indexing {
                        " (indexing now)"
                    } else {
                        ""
                    }
                );
                for p in s
                    .problem
                    .iter()
                    .chain(&s.index_problem)
                    .chain(&s.memory_problem)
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
            "no Hyprland, sway, niri, or Roadbed socket answered",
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
                s.memory_problem.is_none(),
                &format!("memory index ({} sessions)", s.memory_sessions),
                s.memory_problem.as_deref().unwrap_or_default(),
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
