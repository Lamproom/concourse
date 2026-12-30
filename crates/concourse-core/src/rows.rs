//! Rows from each source's data, with the keys each row answers to. Pure:
//! the box gathers the data, these decide what it looks like and does.

use crate::capture::CapturePlan;
use crate::clip::{self, ClipKind, Entry};
use crate::config::Config;
use crate::desktop;
use crate::docs::{Doc, DocHit};
use crate::files::FileIndex;
use crate::hypr::{Bind, Client};
use crate::item::{
    Action, CaptureNote, Icon, Item, Key, MeetingCopy, SaveMeetingNote, Source, Tone,
};
use crate::lamps::NewTask;
use crate::lamps::{
    self, Card, Day, Event, LiveMeeting, LogbookFilter, LogbookStatus, Notif, Player, Recording,
    Vpn, YardTask,
};
use crate::memory::{self, MemoryHit};
use crate::paths;
use crate::query::Mode;
use crate::repos::Repo;
use crate::symbols::Symbol;
use crate::text::one_line;
use crate::time;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// What rows need to know about the moment.
pub struct Ctx<'a> {
    pub now: f64,
    pub config: &'a Config,
    /// The workspace the box opened on (for "bring here").
    pub workspace: i64,
    /// Enter pastes clipboard text and symbols.
    pub paste: bool,
}

fn yard() -> String {
    paths::program("yard").display().to_string()
}

fn waybill() -> String {
    paths::program("waybill").display().to_string()
}

pub fn apps(entries: &[desktop::Entry]) -> Vec<Item> {
    entries
        .iter()
        .map(|e| {
            let sub = if !e.generic.is_empty() {
                e.generic.clone()
            } else {
                one_line(&e.comment, 80)
            };
            let bin = e
                .exec
                .first()
                .map(|p| {
                    Path::new(p)
                        .file_name()
                        .map_or(p.clone(), |f| f.to_string_lossy().into_owned())
                })
                .unwrap_or_default();
            let mut hay = String::with_capacity(
                e.generic.len()
                    + e.comment.len()
                    + bin.len()
                    + e.keywords.iter().map(|k| k.len() + 1).sum::<usize>()
                    + 4,
            );
            hay.push_str(&e.generic);
            for k in &e.keywords {
                hay.push(' ');
                hay.push_str(k);
            }
            hay.push(' ');
            hay.push_str(&bin);
            hay.push(' ');
            hay.push_str(&e.comment);
            let icon = if e.icon.is_empty() {
                Icon::Text(Cow::Owned(crate::item::initials(&e.name)), Tone::Fg)
            } else {
                Icon::Named(e.icon.clone())
            };
            Item::new(format!("app:{}", e.id), Source::App, e.name.clone())
                .sub(sub)
                .icon(icon)
                .hay(hay)
                .act(
                    "open",
                    Key::Enter,
                    Action::Launch {
                        argv: e.exec.clone(),
                        terminal: e.terminal,
                        name: e.id.trim_end_matches(".desktop").to_string(),
                        dir: None,
                    },
                )
                .act(
                    "in a terminal",
                    Key::CtrlEnter,
                    Action::Launch {
                        argv: e.exec.clone(),
                        terminal: true,
                        name: e.id.trim_end_matches(".desktop").to_string(),
                        dir: None,
                    },
                )
        })
        .collect()
}

const UPPER_ASCII: [&str; 26] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S",
    "T", "U", "V", "W", "X", "Y", "Z",
];

fn app_section(title: &str) -> Cow<'static, str> {
    match title.chars().next() {
        Some(c) if c.is_ascii_alphabetic() => {
            Cow::Borrowed(UPPER_ASCII[(c.to_ascii_uppercase() as u8 - b'A') as usize])
        }
        Some(c) if c.is_alphabetic() => Cow::Owned(c.to_uppercase().to_string()),
        _ => Cow::Borrowed("#"),
    }
}

/// Distinct A-Z section letters for `apps` without cloning or sorting `Item`s.
pub fn app_letters(apps: &[Item]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    for a in apps {
        seen.insert(app_section(&a.title));
    }
    seen.into_iter().map(Cow::into_owned).collect()
}

/// Every app A to Z under its first letter, to browse without typing.
pub fn all_apps(apps: &[Item]) -> Vec<Item> {
    let mut order: Vec<(String, usize)> = apps
        .iter()
        .enumerate()
        .map(|(i, a)| (a.title.to_lowercase(), i))
        .collect();
    order.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| apps[a.1].id.cmp(&apps[b.1].id)));
    order
        .into_iter()
        .map(|(_, i)| {
            let a = apps[i].clone();
            let section = app_section(&a.title);
            a.section(section)
        })
        .collect()
}

/// The empty box's last row: the way to [`all_apps`] for a mouse, or for
/// someone who forgot an app's name.
pub fn all_apps_row(count: usize) -> Item {
    Item::new("apps", Source::App, "All apps")
        .sub(format!("{count} apps, A to Z"))
        .text_icon("\u{f003b}", Tone::Frost)
        .act("browse", Key::Enter, Action::Mode(Mode::Apps))
}

pub fn binds(binds: &[Bind]) -> Vec<Item> {
    binds
        .iter()
        .map(|b| {
            let action = match (&b.argv, &b.dispatch) {
                (Some(argv), _) if !argv.is_empty() => Action::spawn(argv),
                (_, Some(expr)) => Action::Dispatch(expr.clone()),
                _ if b.argv.is_some() || b.keys.is_empty() => {
                    Action::Say("This bind has nothing to run".into())
                }
                _ => Action::Say(format!(
                    "Only your window manager can do this one: press {}",
                    b.keys.join("+")
                )),
            };
            let mut it = Item::new(
                format!("bind:{}", b.description),
                Source::Bind,
                b.title.clone(),
            )
            .sub(b.tags.clone())
            .text_icon("⌗", Tone::Frost)
            .hay(b.tags.clone())
            .act("run", Key::Enter, action);
            it.keys = b.keys.clone();
            it
        })
        .collect()
}

/// `yard <what> <id>`, asking the way the task's own guard does: `hold` a
/// second Enter, `type` the board, where its name is typed.
fn guarded(yard_bin: &str, t: &YardTask, title: &str, what: &str, at: Option<&str>) -> Action {
    let mut argv = vec![yard_bin.to_owned(), what.to_owned(), t.id.clone()];
    let guard = if what == "stop" {
        &t.stop_confirm
    } else {
        &t.confirm
    };
    let held = !matches!(guard.as_str(), "" | "none");
    if held {
        argv.extend(["--confirm".into(), t.id.clone()]);
    }
    if let Some(when) = at {
        // One argument: Switchyard reads `fri 17:30` as a single time.
        argv.extend(["--at".into(), when.to_owned()]);
    }
    let run = Action::Run { argv, dir: None };
    let what = if at.is_some() { "schedule" } else { what };
    match guard.as_str() {
        _ if !held => run,
        "type" => Action::Again {
            warn: format!("{title} wants its name typed. Enter again for Switchyard's board"),
            then: Box::new(Action::spawn(&[yard_bin, "show", "--center"])),
        },
        _ => Action::Again {
            warn: format!("{title} asks to be sure. Enter again to {what} it"),
            then: Box::new(run),
        },
    }
}

/// Switchyard tasks. `at` is the `@` time typed after the words.
pub fn yard_tasks(tasks: &[YardTask], at: Option<&str>, ctx: &Ctx) -> Vec<Item> {
    let yard_bin = yard();
    let yard_quoted = shell_quote(&yard_bin);
    tasks
        .iter()
        .map(|t| {
            let title = if t.label.is_empty() {
                t.id.clone()
            } else {
                t.label.clone()
            };
            let mut sub = t.line(ctx.now);
            if let Some(n) = t
                .next_label
                .as_deref()
                .filter(|_| at.is_none() && !t.busy())
            {
                sub = format!("{sub} · next {n}");
            }
            let label: Cow<'static, str> = match at {
                Some(when) => {
                    sub = format!("Runs at {when} · {sub}");
                    Cow::Owned(format!("run at {when}"))
                }
                None => Cow::Borrowed("run"),
            };
            let run_action = guarded(&yard_bin, t, &title, "run", at);
            let stop = guarded(&yard_bin, t, &title, "stop", None);
            let mut it = Item::new(format!("yard:{}", t.id), Source::Task, title)
                .sub(sub)
                .text_icon("Y", Tone::Caution)
                .lamp(Some(t.tone()))
                .hay(format!("{} {} {}", t.id, t.description, t.tags.join(" ")))
                .act(label, Key::Enter, run_action)
                .act(
                    "log",
                    Key::CtrlEnter,
                    Action::Terminal {
                        line: format!("{yard_quoted} log {}", shell_quote(&t.id)),
                        dir: None,
                    },
                )
                .boost(if t.failed() {
                    3.0
                } else if t.busy() {
                    1.0
                } else {
                    0.0
                });
            if t.failed() {
                it = it.act(
                    "ack",
                    Key::Ctrl('a'),
                    Action::run(&[yard_bin.as_str(), "ack", t.id.as_str()]),
                );
            }
            if t.busy() {
                it = it.act("stop", Key::Ctrl('s'), stop);
            }
            it
        })
        .collect()
}

pub fn cards(cards: &[Card]) -> Vec<Item> {
    let wb = waybill();
    let wb_quoted = shell_quote(&wb);
    let board = paths::program("waybill-board").display().to_string();
    cards
        .iter()
        .filter(|c| c.open())
        .map(|c| {
            let mut bits = vec![];
            if let Some(p) = &c.project {
                bits.push(format!("project:{p}"));
            }
            bits.push(c.lane.clone());
            if c.decision {
                bits.push("your call".into());
            }
            let tone = match c.lane.as_str() {
                "yours" | "doing" => Some(Tone::Caution),
                "ready" => Some(Tone::Go),
                _ => None,
            };
            Item::new(format!("card:{}", c.uuid), Source::Card, c.title.clone())
                .sub(format!("Waybill · {}", bits.join(" · ")))
                .text_icon("Wb", Tone::Caution)
                .lamp(tone)
                .hay(format!(
                    "{} {} {}",
                    c.project.as_deref().unwrap_or(""),
                    c.tags.join(" "),
                    c.short()
                ))
                .act(
                    "open the card",
                    Key::Enter,
                    Action::spawn(&[board.as_str(), "--card", c.uuid.as_str()]),
                )
                .act(
                    "show",
                    Key::CtrlEnter,
                    Action::Terminal {
                        line: format!("{wb_quoted} show {}", c.short()),
                        dir: None,
                    },
                )
        })
        .collect()
}

/// The `+` row: the task it will file, then the open tasks it may repeat.
pub fn new_task(text: &str, inferred_project: Option<&str>, known: &[Card]) -> Vec<Item> {
    let mut t = NewTask::parse(text);
    if t.title.is_empty() {
        return vec![
            Item::new("add:empty", Source::Card, "Type a title for the new task")
                .sub("project:name and +tag set those; the project comes from the window you were in")
                .text_icon("+", Tone::Caution)
                .act("", Key::Enter, Action::Say("A task needs a title".into())),
        ];
    }
    let inferred = t.project.is_none() && inferred_project.is_some();
    if t.project.is_none() {
        t.project = inferred_project.map(String::from);
    }
    let mut bits = vec![];
    if let Some(p) = &t.project {
        bits.push(format!(
            "project:{p}{}",
            if inferred {
                " (from the focused window)"
            } else {
                ""
            }
        ));
    }
    bits.extend(t.tags.iter().map(|g| format!("+{g}")));
    if let Some(p) = &t.priority {
        bits.push(format!("priority:{p}"));
    }
    if bits.is_empty() {
        bits.push("no project".into());
    }
    let mut argv = vec![waybill()];
    argv.extend(t.argv());
    let mut out = vec![
        Item::new("add:new", Source::Card, format!("New task: {}", t.title))
            .sub(bits.join(" · "))
            .text_icon("+", Tone::Caution)
            .act(
                "file it",
                Key::Enter,
                Action::Run {
                    argv: argv.clone(),
                    dir: None,
                },
            )
            .act(
                "file it and open the board",
                Key::CtrlEnter,
                Action::Run {
                    argv: vec![
                        "sh".into(),
                        "-c".into(),
                        // The board stays in the foreground: detached and
                        // silent, or the box would wait for it to close.
                        format!(
                            "{} && {{ setsid -f {} >/dev/null 2>&1 </dev/null; }}",
                            argv.iter()
                                .map(|a| shell_quote(a))
                                .collect::<Vec<_>>()
                                .join(" "),
                            shell_quote(&paths::program("waybill-board").display().to_string())
                        ),
                    ],
                    dir: None,
                },
            ),
    ];
    // Open tasks that already say much the same.
    let words: Vec<String> = t
        .title
        .to_lowercase()
        .split_whitespace()
        .filter(|w| w.len() > 3)
        .map(String::from)
        .collect();
    let similar: Vec<Card> = if words.is_empty() {
        vec![]
    } else {
        known
            .iter()
            .filter(|c| c.open())
            .filter(|c| {
                words
                    .iter()
                    .filter(|w| crate::docs::contains_lower(&c.title, w.as_str()))
                    .count()
                    * 2
                    >= words.len().max(2)
            })
            .take(4)
            .cloned()
            .collect()
    };
    for mut it in cards(&similar) {
        it.sub = format!("Already open · {}", it.sub.trim_start_matches("Waybill · "));
        out.push(it);
    }
    out
}

pub fn repos(repos: &[Repo], tasks: &[YardTask], open_cards: &[Card], cfg: &Config) -> Vec<Item> {
    let mut task_stats: HashMap<&str, (usize, bool)> = HashMap::with_capacity(tasks.len());
    for t in tasks {
        if let Some(dir) = t.dir.as_deref() {
            let entry = task_stats.entry(dir).or_insert((0, false));
            entry.0 += 1;
            entry.1 |= t.failed();
        }
    }
    let mut card_counts: HashMap<&str, usize> = HashMap::with_capacity(open_cards.len());
    for c in open_cards {
        if c.open()
            && let Some(proj) = c.project.as_deref()
        {
            *card_counts.entry(proj).or_insert(0) += 1;
        }
    }
    let now = time::now();
    let home = paths::home();
    let editor = format!("{} .", cfg.repos.editor);
    repos
        .iter()
        .map(|r| {
            let dir = r.path.to_string_lossy();
            let (n_tasks, red) = task_stats.get(dir.as_ref()).copied().unwrap_or((0, false));
            let ready = card_counts.get(r.name.as_str()).copied().unwrap_or(0);
            let mut sub = paths::tilde_with_home(&r.path, &home);
            if let Some(b) = &r.branch {
                sub.push_str(" · ");
                sub.push_str(b);
            }
            if n_tasks > 0 {
                use std::fmt::Write as _;
                let _ = write!(
                    sub,
                    " · {n_tasks} yard task{}",
                    if n_tasks == 1 { "" } else { "s" }
                );
            }
            if ready > 0 {
                use std::fmt::Write as _;
                let _ = write!(sub, " · {ready} open in Waybill");
            }
            let dir_owned = dir.into_owned();
            let folder_act = Action::spawn(&["xdg-open", dir_owned.as_str()]);
            Item::new(format!("repo:{dir_owned}"), Source::Repo, r.name.clone())
                .sub(sub)
                .text_icon("⌂", Tone::Go)
                .lamp(red.then_some(Tone::Stop))
                .hay(dir_owned)
                .boost(if r.touched > 0.0 {
                    1.0 / (1.0 + (now - r.touched) / 86_400.0 / 7.0)
                } else {
                    0.0
                })
                .act(
                    "terminal here",
                    Key::Enter,
                    Action::Terminal {
                        line: String::new(),
                        dir: Some(r.path.clone()),
                    },
                )
                .act(
                    "editor",
                    Key::CtrlEnter,
                    Action::Terminal {
                        line: editor.clone(),
                        dir: Some(r.path.clone()),
                    },
                )
                .act("folder", Key::ShiftEnter, folder_act)
        })
        .collect()
}

pub fn reselect_index(items: &[Item], prev_id: Option<&str>, fallback: usize) -> usize {
    if let Some(id) = prev_id
        && let Some(pos) = items.iter().position(|it| it.id == id)
    {
        return pos;
    }
    fallback.min(items.len().saturating_sub(1))
}

pub fn open_with(
    target: &Item,
    path: &Path,
    work_dir: Option<&Path>,
    mime: &str,
    list: &desktop::OpenWithList,
) -> Vec<Item> {
    let rec_sec: Cow<'static, str> = if mime.is_empty() {
        Cow::Borrowed("Recommended")
    } else {
        Cow::Owned(format!("Recommended · {mime}"))
    };
    let mut apps = Vec::with_capacity(list.recommended.len() + list.others.len());
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for (entry, is_default) in &list.recommended {
        if let Some(argv) = desktop::exec_argv_for_file(entry, path) {
            *name_counts
                .entry(entry.name.to_ascii_lowercase())
                .or_insert(0) += 1;
            apps.push((entry, *is_default, rec_sec.clone(), argv));
        }
    }
    for entry in &list.others {
        if let Some(argv) = desktop::exec_argv_for_file(entry, path) {
            *name_counts
                .entry(entry.name.to_ascii_lowercase())
                .or_insert(0) += 1;
            apps.push((entry, false, Cow::Borrowed("Other apps"), argv));
        }
    }

    let mut out = Vec::with_capacity(apps.len() + target.acts.len());
    for (entry, is_default, section, argv) in apps {
        let dup_name = name_counts
            .get(&entry.name.to_ascii_lowercase())
            .is_some_and(|&n| n > 1);
        let sub = if dup_name {
            if !entry.generic.is_empty() {
                format!("{} · {}", entry.generic, entry.id)
            } else {
                entry.id.clone()
            }
        } else if !entry.generic.is_empty() {
            entry.generic.clone()
        } else {
            entry.id.clone()
        };
        let icon = if entry.icon.is_empty() {
            Icon::Text(Cow::Owned(crate::item::initials(&entry.name)), Tone::Fg)
        } else {
            Icon::Named(entry.icon.clone())
        };
        let mut hay = String::with_capacity(
            entry.name.len()
                + entry.id.len()
                + entry.generic.len()
                + entry.keywords.iter().map(|k| k.len() + 1).sum::<usize>()
                + 8,
        );
        hay.push_str(&entry.name);
        hay.push(' ');
        hay.push_str(&entry.id);
        hay.push(' ');
        hay.push_str(&entry.generic);
        for k in &entry.keywords {
            hay.push(' ');
            hay.push_str(k);
        }
        let mut it = Item::new(
            format!("openwith:{}:{}", entry.id, path.display()),
            Source::App,
            entry.name.clone(),
        )
        .sub(sub)
        .icon(icon)
        .section(section)
        .hay(hay)
        .act(
            "open",
            Key::Enter,
            Action::Launch {
                argv,
                terminal: entry.terminal,
                name: entry.id.trim_end_matches(".desktop").to_string(),
                dir: work_dir.map(Path::to_path_buf),
            },
        );
        if is_default {
            it = it.meta("default", Some(Tone::Go));
        }
        if !mime.is_empty() {
            it = it.act(
                "set default",
                Key::Ctrl('d'),
                Action::SetDefaultApp {
                    mime: mime.to_owned(),
                    desktop_id: entry.id.clone(),
                    app_name: entry.name.clone(),
                },
            );
        }
        out.push(it);
    }
    for a in &target.acts {
        if a.key == Key::Enter {
            continue;
        }
        out.push(
            Item::new(
                format!("openwith:act:{}:{}", a.label, target.id),
                Source::File,
                capitalize(&a.label),
            )
            .sub(a.key.label())
            .text_icon("›", Tone::Frost)
            .section("File actions")
            .act(a.label.clone(), Key::Enter, a.action.clone()),
        );
    }
    out
}

pub fn files(index: &FileIndex, order: &[usize], ctx: &Ctx) -> Vec<Item> {
    let notes_root = paths::expand(&ctx.config.notes.root);
    let meetings_root = paths::expand("~/Audio/meetings");
    let home = paths::home();
    order
        .iter()
        .filter_map(|&i| {
            let e = index.entry(i)?;
            Some((e, index.path_of(e)))
        })
        .map(|(f, path)| {
            let p = Path::new(path);
            let is_private = (ctx.config.notes.private && p.starts_with(&notes_root))
                || p.starts_with(&meetings_root);
            let name = p
                .file_name()
                .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
            let parent = p
                .parent()
                .map(|par| paths::tilde_with_home(par, &home))
                .unwrap_or_default();
            let ext: Cow<'static, str> = if f.dir {
                Cow::Borrowed("▸")
            } else {
                p.extension()
                    .map(|e| Cow::Owned(e.to_string_lossy().chars().take(3).collect()))
                    .unwrap_or(Cow::Borrowed("·"))
            };
            let folder = if f.dir {
                p.to_path_buf()
            } else {
                p.parent().map(Path::to_path_buf).unwrap_or_default()
            };
            let meta = if f.mtime > 0.0 {
                time::short_ago(f.mtime, ctx.now)
            } else {
                String::new()
            };
            let mut it = Item::new(format!("file:{path}"), Source::File, name)
                .sub(parent)
                .meta(meta, None)
                .text_icon(ext, if f.dir { Tone::Go } else { Tone::Dim })
                .act("open", Key::Enter, Action::spawn(&["xdg-open", path]))
                .act(
                    "terminal there",
                    Key::CtrlEnter,
                    Action::Terminal {
                        line: String::new(),
                        dir: Some(folder),
                    },
                )
                .act(
                    "copy the path",
                    Key::ShiftEnter,
                    Action::Copy {
                        text: path.to_string(),
                        paste: false,
                    },
                );
            if is_private {
                it = it.private();
            }
            it
        })
        .collect()
}

pub fn clips(entries: &[Entry], dir: &Path, ctx: &Ctx) -> Vec<Item> {
    let store = crate::clip::Store::new(dir);
    entries
        .iter()
        .map(|e| {
            let from = if e.from.is_empty() {
                String::new()
            } else {
                format!("{} · ", e.from)
            };
            let (title, icon, kind) = match clip::classify(e, None) {
                ClipKind::Image => {
                    let dims = e
                        .dims
                        .map(|(w, h)| format!(" · {w} x {h}"))
                        .unwrap_or_default();
                    (
                        format!("Screenshot{dims}"),
                        Icon::Image(store.blob(e)),
                        "image",
                    )
                }
                ClipKind::Color(r, g, b) => (e.preview.clone(), Icon::Swatch(r, g, b), "color"),
                ClipKind::Url => (
                    e.preview.clone(),
                    Icon::Text(Cow::Borrowed("↗"), Tone::Frost),
                    "link url",
                ),
                ClipKind::Secret => (
                    e.shown(),
                    Icon::Text(Cow::Borrowed("SEC"), Tone::Caution),
                    "secret token",
                ),
                ClipKind::Code => (
                    e.preview.clone(),
                    Icon::Text(Cow::Borrowed("{}"), Tone::Go),
                    "code text",
                ),
                ClipKind::Text => (
                    e.preview.clone(),
                    Icon::Text(Cow::Borrowed("Tx"), Tone::Dim),
                    "text",
                ),
            };
            let mut sub = format!("{from}{}", crate::text::bytes(e.bytes));
            if e.pinned {
                sub.push_str(" · pinned");
            }
            if e.expires.is_some() && !e.pinned {
                sub.push_str(" · forgets soon");
            }
            let (meta, meta_tone) = if e.pinned {
                ("pinned".to_string(), Some(Tone::Caution))
            } else {
                (time::short_ago(e.at, ctx.now), None)
            };
            let mut it = Item::new(format!("clip:{}", e.hash), Source::Clip, title)
                .sub(sub)
                .meta(meta, meta_tone)
                .icon(icon)
                .hay(format!("{} {kind}", e.from))
                .act(
                    if ctx.paste { "paste" } else { "copy" },
                    Key::Enter,
                    Action::Clip {
                        hash: e.hash.clone(),
                        paste: ctx.paste,
                    },
                )
                .act(
                    if ctx.paste { "copy only" } else { "paste" },
                    Key::CtrlEnter,
                    Action::Clip {
                        hash: e.hash.clone(),
                        paste: !ctx.paste,
                    },
                )
                .act(
                    if e.pinned { "unpin" } else { "pin" },
                    Key::Ctrl('p'),
                    Action::ClipPin(e.hash.clone()),
                )
                .act("forget", Key::Ctrl('d'), Action::ClipForget(e.hash.clone()))
                .private();
            it.boost = if e.pinned { 0.5 } else { 0.0 };
            it
        })
        .collect()
}

/// Windows, grouped by workspace, most recent first within the order of
/// focus. `board.agent_workspace` is where agents put their windows.
pub fn windows(clients: &[Client], ctx: &Ctx) -> Vec<Item> {
    let mut groups: Vec<(i64, Vec<&Client>)> = vec![];
    for c in clients {
        match groups.iter_mut().find(|(ws, _)| *ws == c.workspace.id) {
            Some((_, v)) => v.push(c),
            None => groups.push((c.workspace.id, vec![c])),
        }
    }
    let mut out = Vec::with_capacity(clients.len());
    for (ws, list) in groups {
        let label: Cow<'static, str> = if ctx.config.board.agent_workspace == Some(ws) {
            Cow::Owned(format!("Workspace {ws} · agents"))
        } else {
            Cow::Owned(format!("Workspace {ws}"))
        };
        for c in list {
            out.push(window_item(c, ctx, Some(label.clone())));
        }
    }
    out
}

/// Windows in focus-history order without workspace section headers.
pub fn windows_flat(clients: &[Client], ctx: &Ctx) -> Vec<Item> {
    clients.iter().map(|c| window_item(c, ctx, None)).collect()
}

fn window_item(c: &Client, ctx: &Ctx, section: Option<Cow<'static, str>>) -> Item {
    let ws = c.workspace.id;
    let title: &str = if c.title.is_empty() {
        &c.class
    } else {
        &c.title
    };
    let (meta, meta_tone) = if ws == ctx.workspace {
        ("HERE".to_string(), Some(Tone::Go))
    } else if ctx.config.board.agent_workspace == Some(ws) {
        ("AGENT".to_string(), Some(Tone::Caution))
    } else {
        (format!("WS {ws}"), None)
    };
    let mut it = Item::new(
        format!("window:{}", c.class),
        Source::Window,
        one_line(title, 120),
    )
    .sub(c.class.clone())
    .meta(meta, meta_tone)
    .icon(Icon::Named(c.class.to_lowercase()))
    .hay(format!("{} {}", c.class, c.initial_class))
    .act("focus", Key::Enter, Action::Focus(c.address.clone()))
    .act(
        "bring here",
        Key::ShiftEnter,
        Action::Bring(c.address.clone()),
    )
    .act(
        "close",
        Key::Ctrl('w'),
        Action::CloseWindow(c.address.clone()),
    )
    .private();
    it.section = section;
    it
}

pub fn symbols(syms: &[Symbol], order: &[usize], ctx: &Ctx) -> Vec<Item> {
    order
        .iter()
        .filter_map(|&i| syms.get(i))
        .map(|s| {
            let title = capitalize(&s.name);
            Item::new(format!("sym:{}", s.text), Source::Symbol, title)
                .sub(if s.emoji { "Emoji" } else { "Symbol" })
                .text_icon(s.text.clone(), Tone::Fg)
                .hay(s.keywords.as_ref().to_owned())
                .act(
                    if ctx.paste { "paste" } else { "copy" },
                    Key::Enter,
                    Action::Copy {
                        text: s.text.as_ref().to_owned(),
                        paste: ctx.paste,
                    },
                )
                .act(
                    if ctx.paste { "copy only" } else { "paste" },
                    Key::CtrlEnter,
                    Action::Copy {
                        text: s.text.as_ref().to_owned(),
                        paste: !ctx.paste,
                    },
                )
        })
        .collect()
}

pub fn notifs(notes: &[Notif], ctx: &Ctx) -> Vec<Item> {
    let telegraph = paths::program("telegraph").display().to_string();
    notes
        .iter()
        .map(|n| {
            let unread = if n.state == "unread" {
                " · unread"
            } else {
                ""
            };
            let title = if n.summary.is_empty() {
                one_line(&n.body, 120)
            } else {
                one_line(&n.summary, 120)
            };
            Item::new(format!("notif:{}", n.id), Source::Notif, title)
                .sub(format!(
                    "{} · {}{unread}",
                    n.app,
                    time::ago(n.at / 1000.0, ctx.now)
                ))
                .text_icon(crate::item::initials(&n.app), Tone::Frost)
                .hay(format!("{} {}", n.app, n.body))
                .lamp((n.state == "unread").then_some(Tone::Frost))
                .act(
                    "open Telegraph",
                    Key::Enter,
                    Action::spawn(&[telegraph.as_str(), "show", "--center"]),
                )
                .act(
                    "copy the text",
                    Key::CtrlEnter,
                    Action::Copy {
                        text: format!("{}\n{}", n.summary, n.body).trim().to_string(),
                        paste: false,
                    },
                )
                .private()
        })
        .collect()
}

/// First-class Markdown note rows for `;` mode.
pub fn docs(docs: &[Doc], hits: &[DocHit], cfg: &Config, now: f64) -> Vec<Item> {
    hits.iter()
        .filter_map(|h| {
            let d = docs.get(h.doc_idx)?;
            let mut bits = vec![if d.folder == "root" {
                paths::tilde(&d.path)
            } else {
                d.folder.clone()
            }];
            if let Some(hd) = &h.matched_heading {
                bits.push(format!("## {}", one_line(hd, 36)));
            } else if !d.tags.is_empty() {
                bits.push(
                    d.tags
                        .iter()
                        .take(3)
                        .map(|t| format!("#{t}"))
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            if !h.matched_excerpt.is_empty() {
                bits.push(one_line(&h.matched_excerpt, 70));
            }
            let meta = if d.mtime > 0.0 {
                time::short_ago(d.mtime, now)
            } else {
                String::new()
            };
            let mut it = Item::new(
                format!(
                    "doc:{}{}",
                    d.path.display(),
                    h.matched_line.map(|l| format!(":{l}")).unwrap_or_default()
                ),
                Source::Doc,
                d.title.clone(),
            )
            .sub(bits.join(" · "))
            .meta(meta, None)
            .text_icon("Md", Tone::Frost)
            .hay(d.meta_hay.clone())
            .section("Best matches · notes")
            .act(
                "open",
                Key::Enter,
                Action::OpenEditor {
                    path: d.path.clone(),
                    line: h.matched_line,
                    workspace: cfg.launch.editor_workspace,
                },
            )
            .act(
                "send to agent",
                Key::CtrlEnter,
                Action::DocForAgent {
                    path: d.path.clone(),
                    line: h.matched_line,
                    send: true,
                },
            )
            .act(
                "copy for agent",
                Key::ShiftEnter,
                Action::DocForAgent {
                    path: d.path.clone(),
                    line: h.matched_line,
                    send: false,
                },
            )
            .act(
                "append",
                Key::Ctrl('a'),
                Action::Query(crate::capture::append_to(&d.rel)),
            );
            if cfg.notes.private {
                it = it.private();
            }
            Some(it)
        })
        .collect()
}

/// Lightweight note rows for `Mode::All` mixed search (metadata only).
pub fn doc_mixed(docs: &[Doc], cfg: &Config, now: f64) -> Vec<Item> {
    docs.iter()
        .map(|d| {
            let mut bits = vec![if d.folder == "root" {
                "notes".to_string()
            } else {
                d.folder.clone()
            }];
            if !d.tags.is_empty() {
                bits.push(
                    d.tags
                        .iter()
                        .take(3)
                        .map(|t| format!("#{t}"))
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            let age = if d.mtime > 0.0 {
                time::short_ago(d.mtime, now)
            } else {
                String::new()
            };
            let mut it = Item::new(
                format!("doc:{}", d.path.display()),
                Source::Doc,
                d.title.clone(),
            )
            .sub(bits.join(" · "))
            .meta(age, None)
            .text_icon("Md", Tone::Frost)
            .hay(d.meta_hay.clone())
            .act(
                "open",
                Key::Enter,
                Action::OpenEditor {
                    path: d.path.clone(),
                    line: None,
                    workspace: cfg.launch.editor_workspace,
                },
            )
            .act(
                "send to agent",
                Key::CtrlEnter,
                Action::DocForAgent {
                    path: d.path.clone(),
                    line: None,
                    send: true,
                },
            )
            .act(
                "copy for agent",
                Key::ShiftEnter,
                Action::DocForAgent {
                    path: d.path.clone(),
                    line: None,
                    send: false,
                },
            );
            if cfg.notes.private {
                it = it.private();
            }
            it
        })
        .collect()
}

/// Quick-capture / append rows (`++` / `;+`).
pub fn capture(plan: Option<&CapturePlan>, related: &[&Doc], cfg: &Config, now: f64) -> Vec<Item> {
    let Some(p) = plan else {
        return vec![
            Item::new("capture:empty", Source::Capture, "Type a note to capture")
                .sub("@note#heading text, /folder/slug text, or plain text for inbox.md")
                .text_icon("+", Tone::Go)
                .act("", Key::Enter, Action::Say("Type a note first".into())),
        ];
    };
    let title = if p.create {
        format!(
            "Create {}",
            p.target
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.rel.clone())
        )
    } else {
        format!(
            "Append to {}",
            p.target
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.rel.clone())
        )
    };
    let mut sub_bits = vec![paths::tilde(&p.target)];
    if let Some(h) = &p.heading {
        sub_bits.push(format!("## {h}"));
    }
    if !p.tags.is_empty() {
        sub_bits.push(
            p.tags
                .iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    let meta = if p.create {
        "NEW".to_string()
    } else {
        format!("LINE {}", p.insert_line)
    };
    let primary = Item::new(
        format!("capture:{}", p.target.display()),
        Source::Capture,
        title,
    )
    .sub(sub_bits.join(" · "))
    .meta(meta, Some(Tone::Go))
    .text_icon("+", Tone::Go)
    .section(if p.create {
        "New note"
    } else {
        "Capture target"
    })
    .act(
        if p.create { "create" } else { "append" },
        Key::Enter,
        Action::CaptureNote(Box::new(CaptureNote {
            target: p.target.clone(),
            heading: p.heading.clone(),
            formatted_line: p.formatted_line.clone(),
            create: p.create,
            open_after: false,
            copy_after: false,
        })),
    )
    .act(
        "and open",
        Key::CtrlEnter,
        Action::CaptureNote(Box::new(CaptureNote {
            target: p.target.clone(),
            heading: p.heading.clone(),
            formatted_line: p.formatted_line.clone(),
            create: p.create,
            open_after: true,
            copy_after: false,
        })),
    )
    .act(
        "and copy",
        Key::ShiftEnter,
        Action::CaptureNote(Box::new(CaptureNote {
            target: p.target.clone(),
            heading: p.heading.clone(),
            formatted_line: p.formatted_line.clone(),
            create: p.create,
            open_after: false,
            copy_after: true,
        })),
    );
    let mut out = vec![primary];

    let line = if p.create {
        format!("- {} {}", time::clock(now), p.body)
    } else {
        p.formatted_line.clone()
    };
    for d in related {
        let mut r = Item::new(
            format!("capture:rel:{}", d.path.display()),
            Source::Doc,
            format!(
                "Append to {}",
                d.path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| d.rel.clone())
            ),
        )
        .sub(format!("Related match · {}", paths::tilde(&d.path)))
        .meta(
            if d.mtime > 0.0 {
                time::short_ago(d.mtime, now)
            } else {
                String::new()
            },
            None,
        )
        .text_icon("Md", Tone::Frost)
        .section("Or redirect to a related note")
        .act(
            "append",
            Key::Enter,
            Action::CaptureNote(Box::new(CaptureNote {
                target: d.path.clone(),
                heading: None,
                formatted_line: line.clone(),
                create: false,
                open_after: false,
                copy_after: false,
            })),
        )
        .act(
            "and open",
            Key::CtrlEnter,
            Action::CaptureNote(Box::new(CaptureNote {
                target: d.path.clone(),
                heading: None,
                formatted_line: line.clone(),
                create: false,
                open_after: true,
                copy_after: false,
            })),
        )
        .act(
            "and copy",
            Key::ShiftEnter,
            Action::CaptureNote(Box::new(CaptureNote {
                target: d.path.clone(),
                heading: None,
                formatted_line: line.clone(),
                create: false,
                open_after: false,
                copy_after: true,
            })),
        );
        if cfg.notes.private {
            r = r.private();
        }
        out.push(r);
    }
    out
}

/// Browse view for Logbook (`?` with empty query): live meeting + filtered
/// recent recordings.
pub fn logbook_browse(
    status: Option<&LogbookStatus>,
    recordings: &[Recording],
    filter: LogbookFilter,
    days: &[Day],
    now: f64,
    cfg: &Config,
) -> Vec<Item> {
    let lb = paths::program("logbook").display().to_string();
    let mut out = vec![];
    if let Some(st) = status
        && let Some(live) = &st.meeting
        && matches!(
            filter,
            LogbookFilter::All | LogbookFilter::Live | LogbookFilter::Marks
        )
        && (filter != LogbookFilter::Marks || !live.marks.is_empty())
    {
        let title = live
            .title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .unwrap_or_else(|| "Live meeting".into());
        let elapsed = time::clock_hms((now - live.started).max(0.0));
        let mut sub_bits = vec![format!("On air · chunk {}", live.chunk)];
        if !live.marks.is_empty() {
            sub_bits.push(format!(
                "{} mark{}",
                live.marks.len(),
                if live.marks.len() == 1 { "" } else { "s" }
            ));
        }
        if !live.source.is_empty() {
            sub_bits.push(live.source.clone());
        }
        if st.dnd_held {
            sub_bits.push("DND on".into());
        }
        out.push(
            Item::new(format!("live:{}", live.dir), Source::Transcript, title)
                .sub(sub_bits.join(" · "))
                .meta(elapsed, Some(Tone::Stop))
                .text_icon("REC", Tone::Stop)
                .lamp(Some(Tone::Stop))
                .section("Live now")
                .act("mark + note", Key::Enter, Action::Query("?+ ".into()))
                .act(
                    "quick mark",
                    Key::Ctrl('m'),
                    Action::run(&[lb.as_str(), "mark"]),
                )
                .act(
                    "stop",
                    Key::Ctrl('s'),
                    Action::run(&[lb.as_str(), "stop", "meeting"]),
                )
                .act(
                    "drawer",
                    Key::Ctrl('o'),
                    Action::spawn(&[lb.as_str(), "toggle", "--center"]),
                )
                .private(),
        );
    }

    for r in recordings {
        if !filter.matches_rec(r) {
            continue;
        }
        let title = lamps::resolve_meeting_title(r, days);
        let job = status.and_then(|st| st.job_for(&r.path));
        if r.kind == "screen" {
            let meta = "MP4".to_string();
            let sub = format!(
                "{} · {} · {}",
                time::date(r.started),
                time::duration_short(r.length),
                crate::text::bytes(r.bytes)
            );
            out.push(
                Item::new(format!("rec:{}", r.path), Source::Transcript, title)
                    .sub(sub)
                    .meta(meta, None)
                    .text_icon("MP4", Tone::Violet)
                    .section("Recent recordings")
                    .act("play", Key::Enter, Action::spawn(&["xdg-open", &r.path]))
                    .act(
                        "open folder",
                        Key::CtrlEnter,
                        Action::spawn(&[
                            "xdg-open",
                            &Path::new(&r.path)
                                .parent()
                                .unwrap_or(Path::new(&r.path))
                                .display()
                                .to_string(),
                        ]),
                    )
                    .private(),
            );
            continue;
        }

        let mut sub_bits = vec![time::date(r.started), time::duration_short(r.length)];
        if r.marks > 0 {
            sub_bits.push(format!(
                "{} mark{}",
                r.marks,
                if r.marks == 1 { "" } else { "s" }
            ));
        }
        let (meta, meta_tone) = if let Some(j) = job {
            let is_brief = j.kind == "brief";
            if j.state == "running" {
                if is_brief {
                    sub_bits.push("Briefing".into());
                    ("BRIEF".into(), Some(Tone::Caution))
                } else {
                    sub_bits.push(format!(
                        "Transcribing {}/{}",
                        (j.done + 1).min(j.total.max(1)),
                        j.total.max(1)
                    ));
                    let pct = j
                        .percent()
                        .map(|p| format!("{p}%"))
                        .unwrap_or_else(|| "RUN".into());
                    (pct, Some(Tone::Caution))
                }
            } else if j.state == "queued" {
                if is_brief {
                    sub_bits.push("Queued for brief".into());
                    ("BRIEF".into(), Some(Tone::Caution))
                } else {
                    sub_bits.push("Queued for transcript".into());
                    ("QUEUE".into(), Some(Tone::Caution))
                }
            } else {
                sub_bits.push(if is_brief {
                    "Brief failed".into()
                } else {
                    "Transcript failed".into()
                });
                ("FAIL".into(), Some(Tone::Stop))
            }
        } else if r.brief_path.is_some() {
            sub_bits.push("brief ready".into());
            if r.followups > 0 {
                sub_bits.push(format!(
                    "{} follow-up{}",
                    r.followups,
                    if r.followups == 1 { "" } else { "s" }
                ));
            }
            ("BRIEF".into(), Some(Tone::Go))
        } else if r.transcript == "ready" {
            sub_bits.push("transcript ready".into());
            (time::duration_short(r.length), None)
        } else {
            sub_bits.push("no transcript".into());
            ("RAW".into(), None)
        };

        let mut it = Item::new(format!("rec:{}", r.path), Source::Transcript, title.clone())
            .sub(sub_bits.join(" · "))
            .meta(meta, meta_tone)
            .text_icon("Lb", Tone::Stop)
            .section("Recent recordings");

        let open_target = r
            .brief_path
            .as_ref()
            .or(r.transcript_path.as_ref())
            .cloned();
        if let Some(tp) = open_target {
            it = it.act(
                "open",
                Key::Enter,
                Action::OpenEditor {
                    path: PathBuf::from(&tp),
                    line: None,
                    workspace: cfg.launch.editor_workspace,
                },
            );
        } else {
            it = it.act(
                "open folder",
                Key::Enter,
                Action::spawn(&["xdg-open", &r.path]),
            );
        }
        it = it.act(
            "copy for agent",
            Key::CtrlEnter,
            Action::MeetingCopy(Box::new(MeetingCopy {
                recording: r.clone(),
                title: title.clone(),
                transcript_only: false,
            })),
        );
        if r.transcript_path.is_some() {
            it = it.act(
                "copy transcript",
                Key::ShiftEnter,
                Action::MeetingCopy(Box::new(MeetingCopy {
                    recording: r.clone(),
                    title: title.clone(),
                    transcript_only: true,
                })),
            );
        }
        it = it.act(
            "save to notes",
            Key::Ctrl('n'),
            Action::SaveMeetingNote(Box::new(SaveMeetingNote {
                recording_path: PathBuf::from(&r.path),
                title,
                started: r.started,
                brief_path: r.brief_path.as_ref().map(PathBuf::from),
                transcript_path: r.transcript_path.as_ref().map(PathBuf::from),
                marks: vec![],
            })),
        );
        out.push(it.private());
    }
    out
}

/// Drop a live mark with an optional short aside (`?+ <aside>`).
pub fn mark_note(text: &str, live: Option<&LiveMeeting>) -> Vec<Item> {
    let lb = paths::program("logbook").display().to_string();
    let Some(m) = live else {
        return vec![
            Item::new(
                "mark:none",
                Source::Transcript,
                "No meeting is recording right now",
            )
            .sub("Enter starts a meeting recording")
            .text_icon("REC", Tone::Dim)
            .act(
                "record meeting",
                Key::Enter,
                Action::run(&[lb.as_str(), "start", "meeting"]),
            ),
        ];
    };
    let note = text.trim();
    let mut argv = vec![lb, "mark".into()];
    if !note.is_empty() {
        argv.push(note.into());
    }
    let title = if note.is_empty() {
        "Drop quick mark".to_string()
    } else {
        format!("Mark: {note}")
    };
    let meeting = m
        .title
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("live meeting");
    vec![
        Item::new("mark:live", Source::Transcript, title)
            .sub(format!("{meeting} · {} mark(s) so far", m.marks.len()))
            .meta("ON AIR", Some(Tone::Stop))
            .text_icon("REC", Tone::Stop)
            .lamp(Some(Tone::Stop))
            .act("drop mark", Key::Enter, Action::Run { argv, dir: None })
            .private(),
    ]
}

/// Hits in Logbook transcripts: (recording, line number, line).
pub fn transcripts(hits: &[(Recording, usize, String)], days: &[Day], cfg: &Config) -> Vec<Item> {
    let now = time::now();
    let home = paths::home();
    hits.iter()
        .filter_map(|(r, n, line)| {
            let path = r.transcript_path.clone()?;
            let title = lamps::resolve_meeting_title(r, days);
            Some(
                Item::new(
                    format!("transcript:{path}:{n}"),
                    Source::Transcript,
                    line.clone(),
                )
                .sub(format!(
                    "{title} · {} · line {n}",
                    time::when(r.started, now)
                ))
                .meta(format!("L{n}"), None)
                .text_icon("Lb", Tone::Stop)
                .act(
                    "open",
                    Key::Enter,
                    Action::OpenEditor {
                        path: PathBuf::from(&path),
                        line: Some(*n),
                        workspace: cfg.launch.editor_workspace,
                    },
                )
                .act(
                    "copy for agent",
                    Key::CtrlEnter,
                    Action::Copy {
                        text: format!(
                            "@{}:{n}\n\n{line}",
                            paths::tilde_with_home(Path::new(&path), &home)
                        ),
                        paste: false,
                    },
                )
                .act(
                    "open the folder",
                    Key::ShiftEnter,
                    Action::spawn(&["xdg-open", &r.path]),
                )
                .private(),
            )
        })
        .collect()
}

/// Cross-agent memory rows (Claude Code, Antigravity, T3 threads) for `??` / `Memory`.
pub fn memory(hits: &[MemoryHit], cfg: &Config, now: f64) -> Vec<Item> {
    hits.iter()
        .map(|h| {
            let (glyph, tone) = match h.kind.as_str() {
                "claude" => ("CC", Tone::Frost),
                "claude-work" => ("CW", Tone::Caution),
                "antigravity" => ("AG", Tone::Violet),
                "t3" => ("T3", Tone::Go),
                _ => ("MM", Tone::Dim),
            };
            let title = if h.title.trim().is_empty() {
                "Untitled session".to_string()
            } else {
                one_line(&h.title, 100)
            };
            let badge = memory::source_badge(&h.kind);
            let mut sub_parts = vec![badge.to_string()];
            if !h.project.is_empty() {
                sub_parts.push(h.project.clone());
            }
            if !h.snippet.trim().is_empty() {
                sub_parts.push(h.snippet.trim().to_string());
            }
            let meta = if h.ts > 0.0 {
                time::short_ago(h.ts, now)
            } else {
                String::new()
            };
            let mut it = Item::new(
                format!("mem:{}:{}", h.session_id, h.seq),
                Source::Memory,
                title.clone(),
            )
            .sub(sub_parts.join(" · "))
            .meta(meta, None)
            .text_icon(glyph, tone)
            .hay(format!("{} {} {} {}", badge, h.project, h.branch, h.role));

            let cwd_opt = (!h.cwd.is_empty())
                .then(|| PathBuf::from(&h.cwd))
                .filter(|p| p.is_dir());
            let is_zst = h.path.ends_with(".zst");
            let file_path = PathBuf::from(&h.path);
            let is_file = h.kind != "t3" && file_path.is_file();

            if h.kind == "t3" {
                it = it.act(
                    "open T3",
                    Key::Enter,
                    Action::OpenT3Thread {
                        thread_id: h.path.clone(),
                        cwd: cwd_opt.clone(),
                    },
                );
            } else if is_file && !is_zst {
                it = it.act(
                    "open",
                    Key::Enter,
                    Action::OpenEditor {
                        path: file_path.clone(),
                        line: (h.line_no > 0).then_some(h.line_no),
                        workspace: cfg.launch.editor_workspace,
                    },
                );
            } else {
                it = it.act(
                    "open window",
                    Key::Enter,
                    Action::OpenMemoryWindow { query: title },
                );
            }

            if matches!(h.kind.as_str(), "claude" | "claude-work")
                && let Some(raw_sid) = h
                    .session_id
                    .strip_prefix("claude:")
                    .or_else(|| h.session_id.strip_prefix("claude-work:"))
                && !raw_sid.starts_with("sub:")
            {
                let resume_cmd = format!("claude --resume {}", shell_quote(raw_sid));
                it = it.act(
                    "resume",
                    Key::CtrlEnter,
                    Action::Terminal {
                        line: resume_cmd,
                        dir: cwd_opt.clone(),
                    },
                );
            } else if let Some(dir) = cwd_opt {
                it = it.act(
                    "terminal",
                    Key::CtrlEnter,
                    Action::Terminal {
                        line: String::new(),
                        dir: Some(dir),
                    },
                );
            }

            it = it
                .act(
                    "copy context",
                    Key::ShiftEnter,
                    Action::CopyMemoryContext {
                        session_id: h.session_id.clone(),
                        focus_seq: h.seq,
                        send: false,
                    },
                )
                .act(
                    "open window",
                    Key::Ctrl('o'),
                    Action::OpenMemoryWindow {
                        query: h.title.clone(),
                    },
                )
                .act(
                    "copy path",
                    Key::Ctrl('y'),
                    Action::Copy {
                        text: h.path.clone(),
                        paste: false,
                    },
                );

            if cfg.memory.private {
                it = it.private();
            }
            it
        })
        .collect()
}

/// The lamps' verbs for the mixed box.
pub struct Verbs<'a> {
    pub next_event: Option<&'a Event>,
    /// The meeting there is a link for, which may be a later one.
    pub next_join: Option<&'a Event>,
    pub player: Option<&'a Player>,
    pub vpn: Option<(&'a str, Vpn)>,
    pub timetable: bool,
    pub telegraph: bool,
    pub switchyard: bool,
    pub lamproom: bool,
    pub logbook: bool,
    pub logbook_status: Option<&'a LogbookStatus>,
    pub paused: bool,
}

pub fn verbs(v: &Verbs, ctx: &Ctx) -> Vec<Item> {
    let me = paths::sibling("concourse").display().to_string();
    let mut out = Vec::with_capacity(20);
    if v.timetable {
        let tt = paths::program("timetable").display().to_string();
        let mut join = vec![tt.clone(), "join".into()];
        if let Some(key) = v.next_join.and_then(Event::join_key) {
            join.extend(["--key".into(), key]);
        }
        let sub = match v.next_join {
            Some(e) => format!(
                "{} · {}",
                e.title,
                if e.start <= ctx.now {
                    "running now".into()
                } else {
                    time::until(e.start, ctx.now)
                }
            ),
            None => "Nothing with a link coming up".into(),
        };
        out.push(
            Item::new("verb:join", Source::Event, "Join the meeting")
                .sub(sub)
                .text_icon("◷", Tone::Violet)
                .hay("timetable meet zoom call standup next")
                .act(
                    "join",
                    Key::Enter,
                    Action::Run {
                        argv: join,
                        dir: None,
                    },
                )
                .private(),
        );
        out.push(
            Item::new("verb:focus", Source::Event, "Focus until the next meeting")
                .sub("Timetable blocks the time")
                .text_icon("◷", Tone::Violet)
                .hay("timetable focus block deep work")
                .act(
                    "start or stop",
                    Key::Enter,
                    Action::Run {
                        argv: vec![tt, "focus".into(), "toggle".into()],
                        dir: None,
                    },
                ),
        );
    }
    if let Some(p) = v.player {
        let playing = p.status == "playing";
        out.push(
            Item::new(
                "verb:play",
                Source::Verb,
                if playing { "Pause" } else { "Play" },
            )
            .sub(format!("{} · {}", p.name, p.track.title))
            .text_icon("♪", Tone::Frost)
            .hay("tannoy music media play pause resume")
            .act(
                "play or pause",
                Key::Enter,
                Action::spawn(&[
                    paths::program("tannoy").display().to_string(),
                    "play-pause".into(),
                ]),
            )
            .private(),
        );
    }
    if let Some((profile, state)) = v.vpn {
        let tablet = paths::program("tablet").display().to_string();
        let (title, cmd) = match state {
            Vpn::Up => (format!("Disconnect the VPN ({profile})"), "disconnect"),
            Vpn::Connecting => (format!("Stop connecting the VPN ({profile})"), "disconnect"),
            Vpn::Off => (format!("Connect the VPN ({profile})"), "connect"),
        };
        let cmd = [tablet.as_str(), cmd, profile];
        out.push(
            Item::new("verb:vpn", Source::Verb, title)
                .sub("Tablet")
                .text_icon("⛨", Tone::Frost)
                .hay("tablet vpn openvpn tunnel work")
                .act("go", Key::Enter, Action::spawn(&cmd)),
        );
    }
    if v.telegraph {
        out.push(
            Item::new("verb:dnd", Source::Verb, "Do not disturb")
                .sub("Telegraph: turn notifications' popups on or off")
                .text_icon("✉", Tone::Frost)
                .hay("telegraph notifications quiet silence dnd")
                .act(
                    "toggle",
                    Key::Enter,
                    Action::spawn(&[
                        paths::program("telegraph").display().to_string(),
                        "dnd".into(),
                        "toggle".into(),
                    ]),
                ),
        );
    }
    if v.switchyard {
        out.push(
            Item::new("verb:yard", Source::Verb, "Switchyard board")
                .sub("Builds, launches, deploys")
                .text_icon("Y", Tone::Caution)
                .hay("yard tasks builds board")
                .act(
                    "open",
                    Key::Enter,
                    Action::spawn(&[yard(), "toggle".into(), "--center".into()]),
                ),
        );
    }
    if v.logbook {
        let lb = paths::program("logbook").display().to_string();
        if let Some(m) = v.logbook_status.and_then(|s| s.meeting.as_ref()) {
            let elapsed = time::clock_hms((ctx.now - m.started).max(0.0));
            out.push(
                Item::new("verb:lb-mark", Source::Verb, "Drop mark in meeting")
                    .sub(format!("On air · {elapsed} · {} mark(s)", m.marks.len()))
                    .text_icon("REC", Tone::Stop)
                    .lamp(Some(Tone::Stop))
                    .hay("logbook mark meeting note heading timestamp")
                    .act("mark", Key::Enter, Action::run(&[lb.as_str(), "mark"]))
                    .private(),
            );
            out.push(
                Item::new("verb:lb-mark-note", Source::Verb, "Drop mark with note...")
                    .sub("Type ?+ followed by a short aside")
                    .text_icon("?+", Tone::Stop)
                    .hay("logbook mark note aside meeting")
                    .act("compose", Key::Enter, Action::Query("?+ ".into())),
            );
            out.push(
                Item::new("verb:lb-stop", Source::Verb, "Stop meeting recording")
                    .sub(format!("On air · {elapsed}"))
                    .text_icon("■", Tone::Stop)
                    .lamp(Some(Tone::Stop))
                    .hay("logbook stop meeting record end")
                    .act(
                        "stop",
                        Key::Enter,
                        Action::run(&[lb.as_str(), "stop", "meeting"]),
                    ),
            );
        } else {
            let hint = if let Some(e) = v.next_event {
                format!("Logbook · {}", e.title)
            } else if let Some(u) = v.logbook_status.and_then(LogbookStatus::other_mic) {
                format!("Logbook · {} holds the mic", u.name)
            } else {
                "Logbook · transcribed when it stops".into()
            };
            out.push(
                Item::new("verb:lb-record", Source::Verb, "Record meeting")
                    .sub(hint)
                    .text_icon("REC", Tone::Stop)
                    .hay("logbook record meeting audio call transcribe")
                    .act(
                        "record",
                        Key::Enter,
                        Action::run(&[lb.as_str(), "start", "meeting"]),
                    )
                    .private(),
            );
            out.push(
                Item::new("verb:lb-screen", Source::Verb, "Record screen")
                    .sub("Logbook · region capture to MP4")
                    .text_icon("MP4", Tone::Violet)
                    .hay("logbook record screen video capture")
                    .act(
                        "record",
                        Key::Enter,
                        Action::spawn(&[lb.as_str(), "toggle", "screen"]),
                    ),
            );
            out.push(
                Item::new("verb:lb-dictate", Source::Verb, "Dictate")
                    .sub("Logbook · start or stop dictation")
                    .text_icon("Mic", Tone::Frost)
                    .hay("logbook dictate voice speech voxtype")
                    .act(
                        "toggle",
                        Key::Enter,
                        Action::spawn(&[lb.as_str(), "dictate"]),
                    ),
            );
        }
    }
    if v.lamproom {
        let lr = paths::program("lamproom").display().to_string();
        out.push(
            Item::new("verb:theme-open", Source::Verb, "Open theme switcher")
                .sub("Lamproom · pick from 8 themes")
                .text_icon("\u{25d0}", Tone::Frost)
                .hay("theme palette colors dark light lamproom depot")
                .act(
                    "open",
                    Key::Enter,
                    Action::spawn(&[lr.as_str(), "toggle", "--center"]),
                ),
        );
        for id in bar_anchor::palette::ThemeId::ALL {
            let mode = if id.is_light() { "light" } else { "dark" };
            out.push(
                Item::new(
                    format!("verb:theme-{}", id.as_str()),
                    Source::Verb,
                    format!("Theme: {}", id.label()),
                )
                .sub(format!("Lamproom · {mode} palette"))
                .text_icon("\u{25d0}", Tone::Frost)
                .hay(format!(
                    "theme palette color {} {mode} lamproom",
                    id.as_str()
                ))
                .act(
                    "apply",
                    Key::Enter,
                    Action::spawn(&[lr.as_str(), "theme", id.as_str()]),
                ),
            );
        }
    }
    out.push(if v.paused {
        Item::new("verb:clip-resume", Source::Verb, "Resume clipboard history")
            .sub("Concourse records what you copy again")
            .text_icon("Cb", Tone::Go)
            .hay("clipboard record history resume")
            .act(
                "resume",
                Key::Enter,
                Action::spawn(&[me.as_str(), "clip", "resume"]),
            )
    } else {
        Item::new(
            "verb:clip-pause",
            Source::Verb,
            "Pause clipboard history for 30 min",
        )
        .sub("Nothing you copy is kept until it resumes")
        .text_icon("Cb", Tone::Dim)
        .hay("clipboard record history pause private incognito")
        .act(
            "pause",
            Key::Enter,
            Action::spawn(&[me.as_str(), "clip", "pause", "30m"]),
        )
    });
    out.push(
        Item::new("verb:reindex", Source::Verb, "Rebuild the file index")
            .sub("Concourse reads your folders again")
            .text_icon("/", Tone::Dim)
            .hay("files index refresh")
            .act(
                "rebuild",
                Key::Enter,
                Action::spawn(&[me.as_str(), "reindex"]),
            ),
    );
    out
}

/// The row for a sum or a conversion.
pub fn calc(text: &str) -> Option<Item> {
    conversion(text).or_else(|| Some(sum(text, crate::calc::eval(text)?)))
}

/// The same in the mixed box, where most text is a search.
pub fn calc_mixed(text: &str) -> Option<Item> {
    conversion(text).or_else(|| Some(sum(text, crate::calc::eval_if_math(text)?)))
}

fn conversion(text: &str) -> Option<Item> {
    let c = crate::calc::convert(text)?;
    Some(calc_value(text, c.value, &c.note))
}

fn sum(text: &str, value: f64) -> Item {
    calc_value(text, crate::calc::format(value), "")
}

/// Shows `value` with `note` after it, and copies only `value`.
fn calc_value(text: &str, value: String, note: &str) -> Item {
    Item::new("calc", Source::Calc, format!("= {value}{note}"))
        .sub(format!("{} · Enter copies", text.trim()))
        .text_icon("=", Tone::Go)
        .act(
            "copy",
            Key::Enter,
            Action::Copy {
                text: value.clone(),
                paste: false,
            },
        )
        .act(
            "paste",
            Key::CtrlEnter,
            Action::Copy {
                text: value,
                paste: true,
            },
        )
}

pub fn web(text: &str, cfg: &Config) -> Item {
    let url = cfg.web.search.replace("{}", &url_encode(text));
    Item::new(
        "web",
        Source::Web,
        format!("Search the web for \"{}\"", one_line(text, 60)),
    )
    .sub(
        cfg.web
            .search
            .split('/')
            .nth(2)
            .unwrap_or("the web")
            .to_string(),
    )
    .text_icon("⌕", Tone::Frost)
    .act("search", Key::Enter, Action::spawn(&["xdg-open", &url]))
}

pub fn run_line(text: &str) -> Vec<Item> {
    if text.trim().is_empty() {
        return vec![
            Item::new("run:empty", Source::Run, "Type a shell line")
                .sub("Enter runs it quietly; Ctrl+Enter in the terminal")
                .text_icon(">", Tone::Dim)
                .act("", Key::Enter, Action::Say("Nothing to run".into())),
        ];
    }
    vec![
        Item::new("run", Source::Run, text.trim().to_string())
            .sub("Enter runs it quietly · Ctrl+Enter in the terminal")
            .text_icon(">", Tone::Frost)
            .act("run", Key::Enter, Action::spawn(&["sh", "-c", text]))
            .act(
                "in the terminal",
                Key::CtrlEnter,
                Action::Terminal {
                    line: text.to_string(),
                    dir: None,
                },
            ),
    ]
}

/// dmenu lines: shown as sent, answered by index.
pub fn lines(lines: &[String]) -> Vec<Item> {
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let mut it = Item::new(format!("line:{i}"), Source::Line, l.clone()).act(
                "pick",
                Key::Enter,
                Action::Pick(i),
            );
            it.icon = Icon::Text(Cow::Borrowed(""), Tone::Dim);
            it
        })
        .collect()
}

pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    let Some(f) = c.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(s.len());
    out.extend(f.to_uppercase());
    out.push_str(c.as_str());
    out
}

pub fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+=:,@~".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn url_encode(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let trimmed = s.trim();
    let mut out = String::with_capacity(trimmed.len());
    for b in trimmed.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0xf) as usize] as char);
            }
        }
    }
    out
}

/// The window a task is being typed from: its repo, as a Waybill project
/// that exists.
pub fn project_for(cwd: Option<&Path>, known: &[String]) -> Option<String> {
    let root = crate::repos::root_of(cwd?)?;
    let name = root.file_name()?.to_string_lossy().into_owned();
    known.contains(&name).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(cfg: &Config) -> Ctx<'_> {
        Ctx {
            now: 1000.0,
            config: cfg,
            workspace: 1,
            paste: true,
        }
    }

    #[test]
    fn all_apps_go_a_to_z() {
        let app = |id: &str, name: &str| Item::new(id, Source::App, name);
        let v = all_apps(&[app("3", "zathura"), app("2", "Blender"), app("1", "7-Zip")]);
        let got: Vec<_> = v
            .iter()
            .map(|a| (a.section.as_deref().unwrap(), a.title.as_str()))
            .collect();
        assert_eq!(got, [("#", "7-Zip"), ("B", "Blender"), ("Z", "zathura")]);
        assert!(!all_apps_row(3).acts[0].action.closes());
    }

    #[test]
    fn a_failed_task_ranks_and_acks() {
        let cfg = Config::default();
        let t: Vec<YardTask> = serde_json::from_str(
            r#"[{"id":"kd","label":"kepler452b deploy","phase":"failed","last":{"outcome":"failed","at":160},"confirm":"none"},
               {"id":"rel","label":"switchyard release","phase":"idle","confirm":"hold"},
               {"id":"wipe","label":"wipe","phase":"running","confirm":"type","stop_confirm":"hold"}]"#,
        )
        .unwrap();
        let rows = yard_tasks(&t, None, &ctx(&cfg));
        assert_eq!(rows[0].lamp, Some(Tone::Stop));
        assert!(rows[0].boost > rows[1].boost);
        assert!(rows[0].action_for(Key::Ctrl('a')).is_some());
        // Without its --confirm Switchyard refuses a guarded run.
        let then = |a: &Action| match a {
            Action::Again { then, .. } => match &**then {
                Action::Run { argv, .. } | Action::Spawn { argv, .. } => argv[1..].join(" "),
                a => panic!("{a:?}"),
            },
            a => panic!("{a:?}"),
        };
        assert_eq!(then(&rows[1].acts[0].action), "run rel --confirm rel");
        assert_eq!(then(&rows[2].acts[0].action), "show --center");
        assert_eq!(
            then(&rows[2].action_for(Key::Ctrl('s')).unwrap().action),
            "stop wipe --confirm wipe"
        );
        let at = yard_tasks(&t, Some("fri 17:30"), &ctx(&cfg));
        match &at[0].acts[0].action {
            Action::Run { argv, .. } => {
                assert_eq!(&argv[1..], ["run", "kd", "--at", "fri 17:30"])
            }
            a => panic!("{a:?}"),
        }
        assert_eq!(
            then(&at[1].acts[0].action),
            "run rel --confirm rel --at fri 17:30"
        );
    }

    #[test]
    fn new_task_rows() {
        let known: Vec<Card> = serde_json::from_str(r#"[{"uuid":"12345678-x","title":"Trim elephant providers","project":"dot-files","lane":"ready"}]"#).unwrap();
        let rows = new_task(
            "trim elephant providers +desktop",
            Some("dot-files"),
            &known,
        );
        assert_eq!(rows[0].title, "New task: Trim elephant providers");
        assert!(
            rows[0]
                .sub
                .contains("project:dot-files (from the focused window)")
        );
        assert_eq!(rows.len(), 2);
        assert!(rows[1].sub.starts_with("Already open"));
    }

    #[test]
    fn calc_and_web() {
        assert_eq!(calc("2^10").unwrap().title, "= 1024");
        assert!(calc("kitty").is_none());
        // The unit is shown, and stays out of what Enter copies.
        let c = calc_mixed("5 mi to km").unwrap();
        assert_eq!(c.title, "= 8.04672 km");
        match &c.acts[0].action {
            Action::Copy { text, .. } => assert_eq!(text, "8.04672"),
            a => panic!("{a:?}"),
        }
        let w = web("rust & gtk", &Config::default());
        match &w.acts[0].action {
            Action::Spawn { argv, .. } => {
                assert_eq!(argv[1], "https://www.google.com/search?q=rust+%26+gtk")
            }
            a => panic!("{a:?}"),
        }
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("/home/x/y.md"), "/home/x/y.md");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn windows_group_by_workspace() {
        let c: Vec<Client> = serde_json::from_str(
            r#"[{"address":"0xa","workspace":{"id":2},"class":"slack","title":"DM"},
               {"address":"0xb","workspace":{"id":10},"class":"Kepler","title":"bot play"},
               {"address":"0xc","workspace":{"id":2},"class":"chrome","title":"PagerDuty"}]"#,
        )
        .unwrap();
        let mut cfg = Config::default();
        cfg.board.agent_workspace = Some(10);
        let rows = windows(&c, &ctx(&cfg));
        let sections: Vec<_> = rows.iter().map(|r| r.section.clone().unwrap()).collect();
        assert_eq!(
            sections,
            vec!["Workspace 2", "Workspace 2", "Workspace 10 · agents"]
        );
        assert_eq!(rows[0].meta, "WS 2");
        assert_eq!(rows[2].meta, "AGENT");
    }

    #[test]
    fn clips_and_files_set_icons_and_meta() {
        let cfg = Config::default();
        let e = Entry {
            hash: "abc".into(),
            kind: clip::Kind::Text,
            preview: "#88c0d0".into(),
            bytes: 7,
            at: 880.0,
            from: "kitty".into(),
            pinned: true,
            expires: None,
            dims: None,
            secret: false,
        };
        let items = clips(&[e], Path::new("/tmp"), &ctx(&cfg));
        assert_eq!(items[0].icon, Icon::Swatch(0x88, 0xc0, 0xd0));
        assert_eq!(items[0].meta, "pinned");
        assert_eq!(items[0].meta_tone, Some(Tone::Caution));
    }

    #[test]
    fn lamproom_theme_verbs_emit_switcher_and_all_eight_themes() {
        let cfg = Config::default();
        let v = Verbs {
            next_event: None,
            next_join: None,
            player: None,
            vpn: None,
            timetable: false,
            telegraph: false,
            switchyard: false,
            lamproom: true,
            logbook: false,
            logbook_status: None,
            paused: false,
        };
        let items = verbs(&v, &ctx(&cfg));
        let theme_ids: Vec<_> = items
            .iter()
            .filter(|i| i.id.starts_with("verb:theme-"))
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(theme_ids.len(), 9);
        assert!(theme_ids.contains(&"verb:theme-open"));
        for id in bar_anchor::palette::ThemeId::ALL {
            let expected = format!("verb:theme-{}", id.as_str());
            assert!(theme_ids.contains(&expected.as_str()), "missing {expected}");
        }
    }

    #[test]
    fn notes_and_audio_files_are_private() {
        let cfg = Config::default();
        let mut idx = FileIndex::default();
        idx.push(
            &paths::expand("~/Sites/notes/signet.md")
                .display()
                .to_string(),
            990.0,
            false,
        );
        idx.push(
            &paths::expand("~/Sites/concourse/README.md")
                .display()
                .to_string(),
            990.0,
            false,
        );
        let items = files(&idx, &[0, 1], &ctx(&cfg));
        assert!(items[0].private);
        assert!(!items[1].private);
    }

    #[test]
    fn logbook_live_verbs_and_mark_note() {
        let cfg = Config::default();
        let st = LogbookStatus {
            meeting: Some(LiveMeeting {
                dir: "/m".into(),
                started: 900.0,
                marks: vec![lamps::MeetingMark {
                    at: 12.0,
                    ..Default::default()
                }],
                title: Some("Standup".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let v = Verbs {
            next_event: None,
            next_join: None,
            player: None,
            vpn: None,
            timetable: false,
            telegraph: false,
            switchyard: false,
            lamproom: false,
            logbook: true,
            logbook_status: Some(&st),
            paused: false,
        };
        let ids: Vec<_> = verbs(&v, &ctx(&cfg)).into_iter().map(|i| i.id).collect();
        assert!(ids.contains(&"verb:lb-mark".to_string()));
        assert!(ids.contains(&"verb:lb-stop".to_string()));
        let mn = mark_note("ask about KMS", st.meeting.as_ref());
        assert_eq!(mn[0].title, "Mark: ask about KMS");
        assert!(mn[0].private);
    }

    #[test]
    fn open_with_builds_default_launch_and_file_actions() {
        let path = Path::new("/tmp/notes/report.pdf");
        let dir = Path::new("/tmp/notes");
        let target = Item::new("file:/tmp/notes/report.pdf", Source::File, "report.pdf")
            .act(
                "open",
                Key::Enter,
                Action::spawn(&["xdg-open", "/tmp/notes/report.pdf"]),
            )
            .act(
                "terminal there",
                Key::CtrlEnter,
                Action::Terminal {
                    line: String::new(),
                    dir: Some(dir.to_path_buf()),
                },
            )
            .act(
                "copy the path",
                Key::ShiftEnter,
                Action::Copy {
                    text: "/tmp/notes/report.pdf".into(),
                    paste: false,
                },
            );
        let list = desktop::OpenWithList {
            recommended: vec![(
                desktop::Entry {
                    id: "okular.desktop".into(),
                    name: "Okular".into(),
                    generic: "Document Viewer".into(),
                    raw_exec: "okular %U".into(),
                    ..Default::default()
                },
                true,
            )],
            others: vec![desktop::Entry {
                id: "chrome.desktop".into(),
                name: "Chrome".into(),
                raw_exec: "google-chrome %f".into(),
                ..Default::default()
            }],
        };
        let rows = open_with(&target, path, Some(dir), "application/pdf", &list);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].meta, "default");
        assert_eq!(rows[0].meta_tone, Some(Tone::Go));
        assert_eq!(
            rows[0].section.as_deref(),
            Some("Recommended · application/pdf")
        );
        assert_eq!(
            rows[0].action_for(Key::Enter).unwrap().action,
            Action::Launch {
                argv: vec!["okular".into(), "file:///tmp/notes/report.pdf".into()],
                terminal: false,
                name: "okular".into(),
                dir: Some(dir.to_path_buf()),
            }
        );
        assert_eq!(
            rows[0].action_for(Key::Ctrl('d')).unwrap().action,
            Action::SetDefaultApp {
                mime: "application/pdf".into(),
                desktop_id: "okular.desktop".into(),
                app_name: "Okular".into(),
            }
        );
        assert_eq!(rows[1].section.as_deref(), Some("Other apps"));
        assert_eq!(rows[2].section.as_deref(), Some("File actions"));
        assert_eq!(rows[3].section.as_deref(), Some("File actions"));
    }

    #[test]
    fn reselect_index_follows_promoted_default() {
        let path = Path::new("/tmp/notes/report.pdf");
        let target = Item::new("file:/tmp/notes/report.pdf", Source::File, "report.pdf");
        let chrome = desktop::Entry {
            id: "google-chrome.desktop".into(),
            name: "Google Chrome".into(),
            raw_exec: "chrome %U".into(),
            ..Default::default()
        };
        let obsidian = desktop::Entry {
            id: "obsidian.desktop".into(),
            name: "Obsidian".into(),
            raw_exec: "obsidian %U".into(),
            ..Default::default()
        };
        let okular = desktop::Entry {
            id: "okularApplication_pdf.desktop".into(),
            name: "Okular".into(),
            raw_exec: "okular %U".into(),
            ..Default::default()
        };
        let before = open_with(
            &target,
            path,
            None,
            "application/pdf",
            &desktop::OpenWithList {
                recommended: vec![(chrome.clone(), true), (obsidian.clone(), false)],
                others: vec![okular.clone()],
            },
        );
        let prev_id = before[2].id.clone();
        let after = open_with(
            &target,
            path,
            None,
            "application/pdf",
            &desktop::OpenWithList {
                recommended: vec![(okular, true), (chrome, false), (obsidian, false)],
                others: vec![],
            },
        );
        assert_eq!(reselect_index(&after, Some(&prev_id), 2), 0);
        assert_eq!(reselect_index(&after, Some("missing"), 99), 2);
        assert_eq!(reselect_index(&[], Some("missing"), 5), 0);
    }

    #[test]
    fn open_with_disambiguates_colliding_names() {
        let path = Path::new("/tmp/notes/report.pdf");
        let target = Item::new("file:/tmp/notes/report.pdf", Source::File, "report.pdf");
        let list = desktop::OpenWithList {
            recommended: vec![
                (
                    desktop::Entry {
                        id: "okularApplication_pdf.desktop".into(),
                        name: "Okular".into(),
                        generic: "Document Viewer".into(),
                        raw_exec: "okular %U".into(),
                        ..Default::default()
                    },
                    true,
                ),
                (
                    desktop::Entry {
                        id: "org.kde.okular.desktop".into(),
                        name: "Okular".into(),
                        raw_exec: "okular %U".into(),
                        ..Default::default()
                    },
                    false,
                ),
            ],
            others: vec![desktop::Entry {
                id: "unique.desktop".into(),
                name: "Unique".into(),
                generic: "Editor".into(),
                raw_exec: "unique %f".into(),
                ..Default::default()
            }],
        };
        let rows = open_with(&target, path, None, "application/pdf", &list);
        assert_eq!(
            rows[0].sub,
            "Document Viewer · okularApplication_pdf.desktop"
        );
        assert_eq!(rows[1].sub, "org.kde.okular.desktop");
        assert_eq!(rows[2].sub, "Editor");
    }
}
