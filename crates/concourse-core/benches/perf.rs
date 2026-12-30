use concourse_core::clip::{self, Copied, Store};
use concourse_core::config::Config;
use concourse_core::files::FileIndex;
use concourse_core::history::History;
use concourse_core::hypr::{Bind, Client, Workspace};
use concourse_core::item::{Act, Action, Item};
use concourse_core::lamps::{
    Card, LogbookStatus, YardGit, YardJob, YardLast, YardMachine, YardRun, YardRunning,
    YardSummary, YardTask,
};
use concourse_core::matcher::Highlighter;
use concourse_core::power::{self, Layover, Power};
use concourse_core::rows::{self, Ctx, Verbs};
use concourse_core::symbols::{self, Symbol};
use concourse_core::{capture, desktop, docs, files, markdown, matcher, proc, repos, time, yard};
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct BenchResult {
    name: &'static str,
    median_us: f64,
    p95_us: f64,
    iters: usize,
}

fn bench(name: &'static str, mut f: impl FnMut()) -> BenchResult {
    // Warm up briefly.
    let warm_end = Instant::now() + Duration::from_millis(20);
    while Instant::now() < warm_end {
        f();
    }
    let mut samples = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(200);
    let min_iters = 5;
    while samples.len() < min_iters || (Instant::now() < deadline && samples.len() < 2000) {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let median_us = samples[samples.len() / 2];
    let p95_idx = ((samples.len() as f64) * 0.95).floor() as usize;
    let p95_us = samples[p95_idx.min(samples.len() - 1)];
    BenchResult {
        name,
        median_us,
        p95_us,
        iters: samples.len(),
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("concourse-perf-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_apps(n: usize) -> Vec<desktop::Entry> {
    let words = [
        "terminal", "browser", "editor", "music", "video", "chat", "notes", "files", "system",
        "monitor",
    ];
    (0..n)
        .map(|i| desktop::Entry {
            id: format!("org.example.app{i}.desktop"),
            name: format!("App {i} {}", words[i % words.len()]),
            generic: format!("Generic {}", words[(i + 3) % words.len()]),
            comment: format!(
                "Launch and manage {} workflows quickly",
                words[i % words.len()]
            ),
            keywords: vec![
                words[i % words.len()].into(),
                words[(i + 1) % words.len()].into(),
                format!("tool{i}"),
            ],
            exec: vec![format!("/usr/bin/app{i}"), "--flag".into()],
            raw_exec: String::new(),
            mime_types: vec![],
            no_display: false,
            wrong_desktop: false,
            icon: format!("app-icon-{i}"),
            terminal: i % 10 == 0,
            wm_class: format!("app{i}"),
            path: PathBuf::from(format!(
                "/usr/share/applications/org.example.app{i}.desktop"
            )),
        })
        .collect()
}

fn make_binds(n: usize) -> Vec<Bind> {
    (0..n)
        .map(|i| Bind {
            argv: None,
            title: format!("Window action {i} toggle focus"),
            tags: "hyprland window workspace move".into(),
            description: format!("Window action {i} toggle focus · hyprland window"),
            keys: vec!["Super".into(), format!("{}", i % 10)],
            dispatch: Some(format!("hl.dsp.focus({{ workspace = {} }})", (i % 10) + 1)),
        })
        .collect()
}

fn make_yard(n: usize, now: f64) -> (Vec<YardTask>, YardSummary) {
    let tags = ["games", "deploy", "checks", "nightly", "builds", ""];
    let mut tasks = Vec::with_capacity(n);
    let mut jobs = Vec::with_capacity(n);
    for i in 0..n {
        let id = format!("repo{}:task-{i}", i % 12);
        let phase = match i {
            0 | 1 => "failed",
            2 => "running",
            3 | 4 => "queued",
            _ => "idle",
        };
        let tag = tags[i % tags.len()];
        tasks.push(YardTask {
            stop_confirm: String::new(),
            approval: None,
            unreachable: None,
            id: id.clone(),
            label: format!("Task {i} build & check"),
            description: format!("Runs checks for service {i}"),
            tags: if tag.is_empty() {
                vec![]
            } else {
                vec![tag.into()]
            },
            phase: phase.into(),
            step: (phase == "running").then(|| "2/4 test".into()),
            message: (phase == "failed").then(|| "2 tables differ".into()),
            error: (phase == "failed").then(|| "assertion failed at line 42".into()),
            last: Some(YardLast {
                outcome: if i < 2 { "failed".into() } else { "ok".into() },
                at: now - (i as f64 + 1.0) * 900.0,
                duration: 4.5 + (i % 7) as f64 * 12.0,
                message: (i < 2).then(|| "diff mismatch".into()),
            }),
            confirm: String::new(),
            dir: Some(format!("/home/nate/Sites/repo-{}", i % 144)),
            schedule: (i % 4 == 0).then(|| "03:00".into()),
            next_label: (i % 4 == 0).then(|| "tonight 03:00".into()),
            log: Some(format!("/tmp/yard-{i}.log")),
            pin: (i < 9).then_some(i as i64 + 1),
            heavy: i % 5 == 0,
            shelf: i >= n.saturating_sub(4),
            watched: false,
            since: now - 35.0,
            mem: (phase == "running").then_some(512 * 1024 * 1024),
            typical: Some(120.0),
            queue_pos: (phase == "queued").then_some(i - 2),
            git: Some(YardGit {
                branch: "main".into(),
                dirty: (i % 3) as u32,
                ahead: (i % 2) as u32,
                behind: 0,
            }),
            place: Some("hoarfrost".into()),
            next_run: Some(now + 3600.0),
            overdue: None,
        });
        jobs.push(YardJob {
            id,
            runs: (0..8)
                .map(|r| YardRun {
                    at: now - (8 - r) as f64 * 3600.0,
                    ok: r != 3 || i >= 2,
                    duration_s: 3.0 + (r * 7) as f64,
                })
                .collect(),
        });
    }
    let summary = YardSummary {
        machines: vec![YardMachine {
            name: "hoarfrost".into(),
            lamp: "amber".into(),
            tasks: n,
            running: vec![YardRunning {
                id: "repo2:task-2".into(),
                label: "Task 2 build & check".into(),
            }],
            jobs,
        }],
    };
    (tasks, summary)
}

fn make_cards(n: usize) -> Vec<Card> {
    let lanes = ["ready", "yours", "doing", "held", "parked", "done"];
    (0..n)
        .map(|i| Card {
            uuid: format!("{i:08x}-1234-5678-9abc-def012345678"),
            title: format!("Implement feature {i} for deploy pipeline"),
            project: Some(format!("repo-{}", i % 144)),
            priority: Some(if i % 3 == 0 { "H" } else { "M" }.into()),
            tags: vec!["perf".into(), format!("area{}", i % 5)],
            lane: lanes[i % lanes.len()].into(),
            blocked: i % 11 == 0,
            decision: i % 7 == 0,
        })
        .collect()
}

fn make_clients(n: usize) -> Vec<Client> {
    (0..n)
        .map(|i| Client {
            address: format!("0x{:x}", 0x1000 + i),
            mapped: true,
            hidden: false,
            workspace: Workspace {
                id: (i % 5 + 1) as i64,
                name: format!("{}", i % 5 + 1),
            },
            class: if i % 2 == 0 { "kitty" } else { "firefox" }.into(),
            title: format!("Window {i} - concourse perf"),
            initial_class: "kitty".into(),
            pid: 1000 + i as i64,
            focus_history_id: i as i64,
        })
        .collect()
}

fn make_history(n_items: usize, now: f64) -> History {
    let mut h = History::default();
    for i in 0..n_items {
        let id = format!("app:org.example.app{i}.desktop");
        for k in 0..40 {
            h.pick(&id, now - (k as f64) * 3600.0 * 7.0);
        }
    }
    h
}

fn seed_repos(dir: &Path, count: usize) -> Vec<repos::Repo> {
    for i in 0..count {
        let r = dir.join(format!("repo-{i}"));
        let git = r.join(".git");
        std::fs::create_dir_all(&git).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(git.join("index"), b"idx").unwrap();
    }
    for i in 0..100 {
        std::fs::write(dir.join(format!("note-{i}.txt")), b"not a repo").unwrap();
    }
    repos::scan(&[dir.to_path_buf()])
}

fn seed_notes(dir: &Path, count: usize) {
    let folders = ["work", "homelab", "games", "infra", "meetings", "ideas"];
    let mut body_chunk = String::new();
    for p in 0..12 {
        body_chunk.push_str(&format!(
            "## Section {p} deploy config\n\n\
             This paragraph describes the **service** configuration and `cargo build` steps \
             for cluster node {p}. We check café metrics, latency budgets, and #ops #perf tags.\n\n\
             - [x] Verify staging deploy config\n\
             - [ ] Check memory caps and cache hit rate\n\n"
        ));
    }
    for i in 0..count {
        let folder = dir.join(folders[i % folders.len()]);
        std::fs::create_dir_all(&folder).unwrap();
        let reps = 1 + (i % 3);
        let mut content = format!(
            "---\ntitle: Note {i} Deploy Guide\ntags: [ops, perf]\n---\n\n# Note {i} Deploy Guide\n\n"
        );
        for _ in 0..reps {
            content.push_str(&body_chunk);
        }
        std::fs::write(folder.join(format!("note-{i}.md")), content).unwrap();
    }
}

fn make_large_markdown() -> String {
    let mut md = String::from("---\ntitle: Big Note\n---\n\n# Big Note\n\n");
    for i in 0..400 {
        md.push_str(&format!(
            "## Heading {i}\n\n\
             Paragraph {i} mentions **KMS**, `concourse-core`, deploy config, and café notes \
             with extra context to keep the file realistic.\n\n\
             | Key | Value | Notes |\n| --- | --- | --- |\n| host-{i} | node-{i} | deploy ready |\n\n\
             - item {i} one\n- [ ] item {i} two\n\n"
        ));
    }
    md
}

fn seed_files_index(dir: &Path, count: usize) -> (PathBuf, FileIndex, Vec<PathBuf>) {
    let idx_path = dir.join("files.idx");
    let mut content = String::with_capacity(count * 72);
    let dirs = [
        "crates/concourse-core/src",
        "crates/concourse-board/src",
        "docs/releases",
        "packaging/examples",
        "src/engine/render",
        "tests/integration",
    ];
    let exts = ["rs", "toml", "md", "css", "json", "py"];
    let mut work = Vec::new();
    for r in 0..12 {
        work.push(PathBuf::from(format!("/home/nate/Sites/project-{r}")));
    }
    for i in 0..count {
        let proj = i % 120;
        let sub = dirs[i % dirs.len()];
        let ext = exts[i % exts.len()];
        let name = if i % 97 == 0 { "main" } else { "module" };
        let mtime = 1_760_000_000u64 - (i as u64 % 500_000);
        content.push_str(&format!(
            "{mtime}\t/home/nate/Sites/project-{proj}/{sub}/{name}_{i}.{ext}\n"
        ));
    }
    std::fs::write(&idx_path, content).unwrap();
    let idx = files::read_index(&idx_path);
    (idx_path, idx, work)
}

fn seed_clips(dir: &Path, count: usize, now: f64) -> (Store, Vec<clip::Entry>, Vec<String>) {
    let store = Store::new(dir);
    let mut big = String::with_capacity(64 * 1024);
    for i in 0..1024 {
        big.push_str(&format!(
            "line {i:04}: cargo test --workspace --locked deploy config ok\n"
        ));
    }
    let mut entries = Vec::with_capacity(count);
    let mut excerpts = Vec::with_capacity(count);
    for i in 0..count {
        let payload = if i % 5 == 0 {
            format!("clip-{i} rust needle\n{}", &big[..big.len() - 64])
        } else {
            format!("clip-{i} https://example.com/item/{i} deploy config")
        };
        let e = store
            .add(
                Copied {
                    data: payload.as_bytes(),
                    from: if i % 2 == 0 { "kitty" } else { "firefox" },
                    at: now - i as f64 * 60.0,
                },
                count,
                10,
            )
            .unwrap()
            .unwrap();
        let ex = store.excerpt(&e, 64 * 1024).unwrap_or_default();
        entries.push(e);
        excerpts.push(ex);
    }
    (store, entries, excerpts)
}

fn make_desktop_texts(count: usize) -> Vec<String> {
    (0..count)
        .map(|i| {
            let hidden = i % 5 == 0;
            let wrong_de = i % 7 == 0;
            format!(
                "[Desktop Entry]\n\
                 Type=Application\n\
                 Name=Example App {i}\n\
                 GenericName=Utility {i}\n\
                 Comment=Does useful work for task {i}\n\
                 Keywords=tool;work;app{i};\n\
                 Exec=/usr/bin/example-{i} --arg %U\n\
                 Icon=example-{i}\n\
                 Terminal=false\n\
                 NoDisplay={}\n\
                 OnlyShowIn={}\n\
                 StartupWMClass=example-{i}\n\n\
                 [Desktop Action new-window]\n\
                 Name=New Window\n\
                 Exec=/usr/bin/example-{i} --new\n",
                if hidden { "true" } else { "false" },
                if wrong_de { "KDE;" } else { "Hyprland;GNOME;" }
            )
        })
        .collect()
}

fn make_symbols_4700() -> Vec<Symbol> {
    let mut syms = symbols::table();
    let mut i = 0;
    while syms.len() < 4700 {
        let code = 0x1F600u32 + (i % 80);
        let kw = vec![format!("emoji{i}"), "arrow".into(), "face".into()];
        if let Some(s) = symbols::emoji(&[code], &format!("Sample Emoji {i}"), &kw) {
            syms.push(s);
        }
        i += 1;
    }
    syms.truncate(4700);
    syms
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            _ => out.push(c),
        }
    }
    out
}

fn main() {
    let mut json_out: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--json" {
            json_out = args.next().map(PathBuf::from);
        }
    }

    let now = time::now();
    let cfg = Config::default();
    let ctx = Ctx {
        now,
        config: &cfg,
        workspace: 1,
        paste: true,
    };

    let tmp = temp_dir("core");
    let repos_dir = tmp.join("repos");
    let notes_dir = tmp.join("notes");
    let files_dir = tmp.join("files");
    let clip_dir = tmp.join("clip");
    std::fs::create_dir_all(&repos_dir).unwrap();
    std::fs::create_dir_all(&notes_dir).unwrap();
    std::fs::create_dir_all(&files_dir).unwrap();
    std::fs::create_dir_all(&clip_dir).unwrap();

    let apps_raw = make_apps(103);
    let app_rows = rows::apps(&apps_raw);
    let bind_rows = rows::binds(&make_binds(40));
    let (yard_tasks, yard_summary) = make_yard(50, now);
    let cards = make_cards(80);
    let open_cards: Vec<Card> = cards.iter().filter(|c| c.open()).cloned().collect();
    let clients = make_clients(20);
    let history = make_history(200, now);
    let repo_list = seed_repos(&repos_dir, 144);
    seed_notes(&notes_dir, 207);
    let mut notes_cfg = cfg.notes.clone();
    notes_cfg.root = notes_dir.display().to_string();
    let doc_list = docs::scan(&notes_cfg);
    let large_md = make_large_markdown();
    let (idx_path, file_index, work_roots) = seed_files_index(&files_dir, 50_000);
    let real_files_dir = tmp.join("files-real");
    std::fs::create_dir_all(&real_files_dir).unwrap();
    let (_, file_index_real, _) = seed_files_index(&real_files_dir, 2_861);
    let (clip_store, clip_entries, clip_excerpts) = seed_clips(&clip_dir, 200, now);
    let scattered_excerpts: Vec<String> = (0..200)
        .map(|i| {
            if i == 100 {
                "deploy config exact match".into()
            } else {
                let mut s = String::with_capacity(64 * 1024);
                s.push_str("d e p l o y c o n f i g ");
                while s.len() + 64 < 64 * 1024 {
                    s.push_str("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef");
                }
                s
            }
        })
        .collect();
    let desktop_texts = make_desktop_texts(103);
    let syms_4700 = make_symbols_4700();
    let sym_rows = rows::symbols(&syms_4700, &(0..syms_4700.len()).collect::<Vec<_>>(), &ctx);
    let hour_now = time::hour(now);
    let running_names = yard_summary.running();
    let lb = LogbookStatus::default();
    let desktops = vec!["hyprland".to_string()];
    let mut clip_cfg_store_count = 0usize;
    let small_clip_payload = b"hello benchmark clip payload 123456".repeat(2);
    let large_clip_64k = vec![b'x'; 64 * 1024];

    let mut results = Vec::new();

    results.push(bench("all_keystroke_build_and_rank", || {
        let mut pool = Vec::with_capacity(
            app_rows.len()
                + bind_rows.len()
                + yard_tasks.len()
                + open_cards.len()
                + repo_list.len()
                + doc_list.len()
                + clients.len()
                + 32,
        );
        pool.extend(app_rows.iter().cloned());
        pool.extend(bind_rows.iter().cloned());
        pool.extend(rows::yard_tasks(&yard_tasks, None, &ctx));
        pool.extend(rows::cards(&open_cards));
        pool.extend(rows::repos(&repo_list, &yard_tasks, &open_cards, &cfg));
        pool.extend(rows::doc_mixed(&doc_list, &cfg, now));
        pool.extend(rows::verbs(
            &Verbs {
                next_event: None,
                player: None,
                next_join: None,
                vpn: Some(("wg0", concourse_core::lamps::Vpn::Up)),
                timetable: true,
                telegraph: true,
                switchyard: true,
                lamproom: true,
                logbook: true,
                logbook_status: Some(&lb),
                paused: false,
            },
            &ctx,
        ));
        pool.extend(power::items(&Power {
            layover: Layover::Running,
            running: &running_names,
            recording: None,
            update_running: false,
            preflight: None,
        }));
        pool.extend(rows::windows(&clients, &ctx));
        let order = matcher::rank(&pool, "dep", |it| {
            history.score_local_at(&it.id, now, hour_now)
        });
        let mut hl = Highlighter::new("dep");
        let mut idx_buf = Vec::new();
        for &i in order.iter().take(40) {
            hl.indices(&pool[i].title, &mut idx_buf);
            black_box(idx_buf.len());
        }
        black_box(order.len());
    }));

    results.push(bench("clip_keystroke_200", || {
        let mut items = rows::clips(&clip_entries, &clip_dir, &ctx);
        for (it, ex) in items.iter_mut().zip(clip_excerpts.iter()) {
            it.hay = format!("{} {}", it.hay, ex);
        }
        let order = matcher::rank(&items, "needle", |_| 0.0);
        black_box(order.len());
    }));

    results.push(bench("files_read_index_50k", || {
        let idx = files::read_index(&idx_path);
        black_box(idx.len());
    }));

    results.push(bench("files_search_50k_short", || {
        let hits = files::search(&file_index, "main", now, &work_roots, 40);
        black_box(hits.len());
    }));

    results.push(bench("files_search_50k_empty", || {
        let hits = files::search(&file_index, "", now, &work_roots, 40);
        black_box(hits.len());
    }));

    results.push(bench("docs_scan_207", || {
        let ds = docs::scan(&notes_cfg);
        black_box(ds.len());
    }));

    results.push(bench("docs_search_207_ascii", || {
        let hits = docs::search(&doc_list, None, "deploy config", now, 40);
        black_box(hits.len());
    }));

    results.push(bench("docs_search_207_nonascii", || {
        let hits = docs::search(&doc_list, None, "café", now, 40);
        black_box(hits.len());
    }));

    results.push(bench("markdown_parse_empty", || {
        let blocks = markdown::parse(&large_md, "", None, 18);
        let mut spans = 0usize;
        for b in &blocks {
            if let markdown::Block::Paragraph { text, .. } = b {
                spans += markdown::inline_spans(text, "").len();
            }
        }
        black_box((blocks.len(), spans));
    }));

    results.push(bench("markdown_parse_query", || {
        let blocks = markdown::parse(&large_md, "deploy config", Some(1200), 18);
        let mut spans = 0usize;
        for b in &blocks {
            if let markdown::Block::Paragraph { text, .. } = b {
                spans += markdown::inline_spans(text, "deploy config").len();
            }
        }
        black_box((blocks.len(), spans));
    }));

    results.push(bench("symbols_table_load", || {
        let t = symbols::table();
        black_box(t.len());
    }));

    results.push(bench("symbols_rank_4700", || {
        let order = matcher::rank(&sym_rows, "arr", |_| 0.0);
        black_box(order.len());
    }));

    results.push(bench("yard_screen_50", || {
        let scr = yard::screen(&yard_tasks, Some(&yard_summary), &ctx);
        black_box(scr.items.len());
    }));

    results.push(bench("capture_keystroke", || {
        let plan = capture::parse("@note-10 deploy update #ops", &doc_list, &notes_cfg, now);
        let rel = capture::related_docs("deploy update ops", Path::new(""), &doc_list, 5);
        black_box((plan.is_some(), rel.len()));
    }));

    results.push(bench("desktop_parse_103", || {
        let mut kept = 0usize;
        for t in &desktop_texts {
            if desktop::parse(t, &desktops).is_some() {
                kept += 1;
            }
        }
        black_box(kept);
    }));

    results.push(bench("repos_scan_144", || {
        let rs = repos::scan(std::slice::from_ref(&repos_dir));
        black_box(rs.len());
    }));

    results.push(bench("clip_store_add_and_summary", || {
        clip_cfg_store_count += 1;
        let mut data = small_clip_payload.clone();
        data.extend_from_slice(clip_cfg_store_count.to_string().as_bytes());
        let added = clip_store
            .add(
                Copied {
                    data: &data,
                    from: "kitty",
                    at: now + clip_cfg_store_count as f64,
                },
                200,
                10,
            )
            .unwrap()
            .unwrap();
        let sum = clip_store.summary(now + clip_cfg_store_count as f64);
        let _ = clip_store.excerpt(&added, 64 * 1024);
        black_box((sum.0, large_clip_64k.len()));
    }));

    // Seed one 64K clip and measure excerpt directly.
    let big_entry = clip_store
        .add(
            Copied {
                data: &large_clip_64k,
                from: "kitty",
                at: now + 99999.0,
            },
            200,
            10,
        )
        .unwrap()
        .unwrap();
    results.push(bench("clip_excerpt_64k", || {
        let ex = clip_store.excerpt(&big_entry, 64 * 1024).unwrap();
        black_box(ex.len());
    }));

    let hist_ids: Vec<String> = (0..200)
        .map(|i| format!("app:org.example.app{i}.desktop"))
        .collect();
    results.push(bench("history_score_200x40", || {
        let mut acc = 0.0f64;
        for id in &hist_ids {
            acc += history.score(id, now, hour_now, time::hour);
        }
        black_box(acc);
    }));

    results.push(bench("proc_output_20", || {
        let mut ok = 0usize;
        for _ in 0..20 {
            if proc::output(&["/bin/true"], Duration::from_secs(2)).is_ok() {
                ok += 1;
            }
        }
        black_box(ok);
    }));

    // Companion optimized-API benchmarks for Wave 1 additions.
    let mut reused_hl = Highlighter::new("");
    let mut hl_buf = Vec::new();
    results.push(bench("all_keystroke_opt", || {
        let mut pool = Vec::with_capacity(
            app_rows.len()
                + bind_rows.len()
                + yard_tasks.len()
                + open_cards.len()
                + repo_list.len()
                + doc_list.len()
                + clients.len()
                + 32,
        );
        pool.extend(app_rows.iter().cloned());
        pool.extend(bind_rows.iter().cloned());
        pool.extend(rows::yard_tasks(&yard_tasks, None, &ctx));
        pool.extend(rows::cards(&open_cards));
        pool.extend(rows::repos(&repo_list, &yard_tasks, &open_cards, &cfg));
        pool.extend(rows::doc_mixed(&doc_list, &cfg, now));
        pool.extend(rows::verbs(
            &Verbs {
                next_event: None,
                player: None,
                next_join: None,
                vpn: Some(("wg0", concourse_core::lamps::Vpn::Up)),
                timetable: true,
                telegraph: true,
                switchyard: true,
                lamproom: true,
                logbook: true,
                logbook_status: Some(&lb),
                paused: false,
            },
            &ctx,
        ));
        pool.extend(power::items(&Power {
            layover: Layover::Running,
            running: &running_names,
            recording: None,
            update_running: false,
            preflight: None,
        }));
        pool.extend(rows::windows_flat(&clients, &ctx));
        let order = matcher::rank_top(&pool, "dep", 40, |it| {
            history.score_local_at(&it.id, now, hour_now)
        });
        reused_hl.reparse("dep");
        for &i in &order {
            reused_hl.indices(&pool[i].title, &mut hl_buf);
            black_box(hl_buf.len());
        }
        black_box(order.len());
    }));

    results.push(bench("clip_keystroke_200_opt", || {
        let cands: Vec<(usize, matcher::Candidate<'_>)> = clip_entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                (
                    i,
                    matcher::Candidate {
                        title: &e.preview,
                        hay: &e.from,
                        extra_hay: &clip_excerpts[i],
                        source: concourse_core::item::Source::Clip,
                        boost: if e.pinned { 0.5 } else { 0.0 },
                    },
                )
            })
            .collect();
        let order = matcher::rank_candidates_slice_top(&cands, "needle", 40, |_| 0.0);
        let winners: Vec<clip::Entry> = order.iter().map(|&i| clip_entries[i].clone()).collect();
        let items = rows::clips(&winners, &clip_dir, &ctx);
        black_box(items.len());
    }));

    results.push(bench("clip_keystroke_200_scattered", || {
        let cands: Vec<(usize, matcher::Candidate<'_>)> = clip_entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                (
                    i,
                    matcher::Candidate {
                        title: if i == 100 { "deploy config" } else { "notes" },
                        hay: &e.from,
                        extra_hay: &scattered_excerpts[i],
                        source: concourse_core::item::Source::Clip,
                        boost: 0.0,
                    },
                )
            })
            .collect();
        let order = matcher::rank_candidates_slice_top(&cands, "deploy config", 40, |_| 0.0);
        black_box(order.len());
    }));

    results.push(bench("all_keystroke_nomatch", || {
        let mut pool = Vec::with_capacity(
            app_rows.len()
                + bind_rows.len()
                + yard_tasks.len()
                + open_cards.len()
                + repo_list.len()
                + doc_list.len()
                + clients.len()
                + 32,
        );
        pool.extend(app_rows.iter().cloned());
        pool.extend(bind_rows.iter().cloned());
        pool.extend(rows::yard_tasks(&yard_tasks, None, &ctx));
        pool.extend(rows::cards(&open_cards));
        pool.extend(rows::repos(&repo_list, &yard_tasks, &open_cards, &cfg));
        pool.extend(rows::doc_mixed(&doc_list, &cfg, now));
        pool.extend(rows::windows_flat(&clients, &ctx));
        let order = matcher::rank_top(&pool, "zzzqqq", 40, |it| {
            history.score_local_at(&it.id, now, hour_now)
        });
        black_box(order.len());
    }));

    results.push(bench("files_search_real_2861", || {
        let hits = files::search(&file_index_real, "main", now, &work_roots, 40);
        black_box(hits.len());
    }));

    let mut cold_history = history.clone();
    results.push(bench("history_score_cold_200x40", || {
        cold_history.forget("__never__");
        let mut acc = 0.0f64;
        for id in &hist_ids {
            acc += cold_history.score_local_at(id, now, hour_now);
        }
        black_box(acc);
    }));

    results.push(bench("docs_scan_incremental_207", || {
        let ds = docs::scan_incremental(&notes_cfg, &doc_list);
        black_box(ds.len());
    }));

    results.push(bench("symbols_rank_4700_opt", || {
        let order = matcher::rank_candidates_top(
            syms_4700.iter().enumerate().map(|(i, s)| {
                (
                    i,
                    matcher::Candidate {
                        title: &s.name,
                        hay: &s.keywords,
                        extra_hay: "",
                        source: concourse_core::item::Source::Symbol,
                        boost: 0.0,
                    },
                )
            }),
            "arr",
            64,
            |_| 0.0,
        );
        black_box(order.len());
    }));

    results.push(bench("history_score_local_200x40", || {
        let mut acc = 0.0f64;
        for id in &hist_ids {
            acc += history.score_local_at(id, now, hour_now);
        }
        black_box(acc);
    }));

    results.push(bench("markdown_parse_query_opt", || {
        let blocks = markdown::parse(&large_md, "deploy config", Some(1200), 18);
        let words = markdown::query_words("deploy config");
        let mut spans = 0usize;
        for b in &blocks {
            if let markdown::Block::Paragraph { text, .. } = b {
                spans += markdown::inline_spans_with_words(text, &words).len();
            }
        }
        black_box((blocks.len(), spans));
    }));

    let item_sz = std::mem::size_of::<Item>();
    let act_sz = std::mem::size_of::<Act>();
    let action_sz = std::mem::size_of::<Action>();
    let symbol_sz = std::mem::size_of::<Symbol>();
    let entry_sz = std::mem::size_of::<files::FileEntry>();

    println!(
        "{:<30} {:>12} {:>12} {:>8}",
        "benchmark", "median_us", "p95_us", "iters"
    );
    println!("{}", "-".repeat(66));
    for r in &results {
        println!(
            "{:<30} {:>12.2} {:>12.2} {:>8}",
            r.name, r.median_us, r.p95_us, r.iters
        );
    }
    println!(
        "\nsizes: Item={item_sz}B Act={act_sz}B Action={action_sz}B Symbol={symbol_sz}B FileEntry={entry_sz}B"
    );

    if let Some(path) = json_out {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut j = String::from("{\n  \"benchmarks\": {\n");
        for (i, r) in results.iter().enumerate() {
            let comma = if i + 1 == results.len() { "" } else { "," };
            j.push_str(&format!(
                "    \"{}\": {{\"median_us\": {:.3}, \"p95_us\": {:.3}, \"iters\": {}}}{comma}\n",
                json_escape(r.name),
                r.median_us,
                r.p95_us,
                r.iters
            ));
        }
        j.push_str(&format!(
            "  }},\n  \"sizes\": {{\"Item\": {item_sz}, \"Act\": {act_sz}, \"Action\": {action_sz}, \"Symbol\": {symbol_sz}, \"FileEntry\": {entry_sz}}}\n}}\n"
        ));
        std::fs::write(&path, j).unwrap();
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
