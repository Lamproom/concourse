//! Rows from each source's data, with the keys each row answers to. Pure:
//! the box gathers the data, these decide what it looks like and does.

use crate::clip::{self, ClipKind, Entry};
use crate::config::Config;
use crate::desktop;
use crate::files::Indexed;
use crate::hypr::{Bind, Client};
use crate::item::{Action, Icon, Item, Key, Source, Tone};
use crate::lamps::{Card, Event, NewTask, Note, Player, Recording, YardTask};
use crate::paths;
use crate::query::Mode;
use crate::repos::Repo;
use crate::symbols::Symbol;
use crate::text::one_line;
use crate::time;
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
            let hay = format!(
                "{} {} {} {}",
                e.generic,
                e.keywords.join(" "),
                bin,
                e.comment
            );
            let icon = if e.icon.is_empty() {
                Icon::Text(crate::item::initials(&e.name), Tone::Fg)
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
                    },
                )
                .act(
                    "in a terminal",
                    Key::CtrlEnter,
                    Action::Launch {
                        argv: e.exec.clone(),
                        terminal: true,
                        name: e.id.trim_end_matches(".desktop").to_string(),
                    },
                )
        })
        .collect()
}

/// Every app A to Z under its first letter, to browse without typing.
pub fn all_apps(apps: &[Item]) -> Vec<Item> {
    let mut v = apps.to_vec();
    v.sort_by_cached_key(|a| (a.title.to_lowercase(), a.id.clone()));
    v.into_iter()
        .map(|a| {
            let letter = a.title.chars().next().filter(|c| c.is_alphabetic());
            let section = letter.map_or("#".into(), |c| c.to_uppercase().to_string());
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
            let action = match &b.dispatch {
                Some(expr) => Action::Dispatch(expr.clone()),
                None => Action::Say(format!(
                    "This bind runs Lua that Concourse can't call by itself: press {}",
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

fn yard_tone(t: &YardTask) -> Tone {
    if t.failed() {
        Tone::Stop
    } else if t.busy() {
        Tone::Frost
    } else if t.last.as_ref().is_some_and(|l| l.outcome == "ok") {
        Tone::Go
    } else {
        Tone::Dim
    }
}

/// Switchyard tasks. `at` is the `@` time typed after the words.
pub fn yard_tasks(tasks: &[YardTask], at: Option<&str>, ctx: &Ctx) -> Vec<Item> {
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
            let mut run = vec![yard(), "run".into(), t.id.clone()];
            let label = match at {
                Some(when) => {
                    run.push("--at".into());
                    run.extend(when.split_whitespace().map(String::from));
                    sub = format!("Runs at {when} · {sub}");
                    format!("run at {when}")
                }
                None => "run".into(),
            };
            let run_action = Action::Run {
                argv: run,
                dir: None,
            };
            let run_action = if t.confirm.is_empty() || t.confirm == "none" || at.is_some() {
                run_action
            } else {
                Action::Again {
                    warn: format!("{title} asks to be sure. Enter again to run it"),
                    then: Box::new(run_action),
                }
            };
            let mut it = Item::new(format!("yard:{}", t.id), Source::Task, title)
                .sub(sub)
                .text_icon("Y", Tone::Caution)
                .lamp(Some(yard_tone(t)))
                .hay(format!("{} {} {}", t.id, t.description, t.tags.join(" ")))
                .act(&label, Key::Enter, run_action)
                .act(
                    "log",
                    Key::CtrlEnter,
                    Action::Terminal {
                        line: format!("{} log {}", shell_quote(&yard()), shell_quote(&t.id)),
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
                    Action::run(&[yard(), "ack".into(), t.id.clone()]),
                );
            }
            if t.busy() {
                it = it.act(
                    "stop",
                    Key::Ctrl('s'),
                    Action::run(&[yard(), "stop".into(), t.id.clone()]),
                );
            }
            it
        })
        .collect()
}

pub fn cards(cards: &[Card]) -> Vec<Item> {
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
                    c.project.clone().unwrap_or_default(),
                    c.tags.join(" "),
                    c.short()
                ))
                .act(
                    "open the board",
                    Key::Enter,
                    Action::spawn(&[waybill(), "toggle".into()]),
                )
                .act(
                    "show",
                    Key::CtrlEnter,
                    Action::Terminal {
                        line: format!("{} show {}", shell_quote(&waybill()), c.short()),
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
                        format!(
                            "{} && {} toggle",
                            argv.iter()
                                .map(|a| shell_quote(a))
                                .collect::<Vec<_>>()
                                .join(" "),
                            shell_quote(&waybill())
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
    let similar: Vec<Card> = known
        .iter()
        .filter(|c| c.open())
        .filter(|c| {
            let l = c.title.to_lowercase();
            !words.is_empty()
                && words.iter().filter(|w| l.contains(w.as_str())).count() * 2 >= words.len().max(2)
        })
        .take(4)
        .cloned()
        .collect();
    for mut it in cards(&similar) {
        it.sub = format!("Already open · {}", it.sub.trim_start_matches("Waybill · "));
        out.push(it);
    }
    out
}

pub fn repos(repos: &[Repo], tasks: &[YardTask], open_cards: &[Card], cfg: &Config) -> Vec<Item> {
    repos
        .iter()
        .map(|r| {
            let dir = r.path.display().to_string();
            let n_tasks = tasks
                .iter()
                .filter(|t| t.dir.as_deref() == Some(dir.as_str()))
                .count();
            let red = tasks
                .iter()
                .any(|t| t.dir.as_deref() == Some(dir.as_str()) && t.failed());
            let ready = open_cards
                .iter()
                .filter(|c| c.project.as_deref() == Some(r.name.as_str()) && c.open())
                .count();
            let mut bits = vec![paths::tilde(&r.path)];
            if let Some(b) = &r.branch {
                bits.push(b.clone());
            }
            if n_tasks > 0 {
                bits.push(format!(
                    "{n_tasks} yard task{}",
                    if n_tasks == 1 { "" } else { "s" }
                ));
            }
            if ready > 0 {
                bits.push(format!("{ready} open in Waybill"));
            }
            let editor = format!("{} .", cfg.repos.editor);
            Item::new(format!("repo:{dir}"), Source::Repo, r.name.clone())
                .sub(bits.join(" · "))
                .text_icon("⌂", Tone::Go)
                .lamp(red.then_some(Tone::Stop))
                .hay(dir.clone())
                .boost(if r.touched > 0.0 {
                    1.0 / (1.0 + (time::now() - r.touched) / 86400.0 / 7.0)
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
                        line: editor,
                        dir: Some(r.path.clone()),
                    },
                )
                .act(
                    "folder",
                    Key::ShiftEnter,
                    Action::spawn(&["xdg-open", &dir]),
                )
        })
        .collect()
}

pub fn files(index: &[Indexed], order: &[usize], ctx: &Ctx) -> Vec<Item> {
    order
        .iter()
        .filter_map(|&i| index.get(i))
        .map(|f| {
            let p = PathBuf::from(&f.path);
            let name = p
                .file_name()
                .map_or(f.path.clone(), |n| n.to_string_lossy().into_owned());
            let parent = p.parent().map(paths::tilde).unwrap_or_default();
            let ext = if f.dir {
                "▸".to_string()
            } else {
                p.extension()
                    .map(|e| e.to_string_lossy().chars().take(3).collect())
                    .unwrap_or_else(|| "·".into())
            };
            let folder = if f.dir {
                p.clone()
            } else {
                p.parent().map(Path::to_path_buf).unwrap_or_default()
            };
            let meta = if f.mtime > 0.0 {
                time::short_ago(f.mtime, ctx.now)
            } else {
                String::new()
            };
            Item::new(format!("file:{}", f.path), Source::File, name)
                .sub(parent)
                .meta(meta, None)
                .text_icon(&ext, if f.dir { Tone::Go } else { Tone::Dim })
                .act("open", Key::Enter, Action::spawn(&["xdg-open", &f.path]))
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
                        text: f.path.clone(),
                        paste: false,
                    },
                )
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
                    Icon::Text("↗".into(), Tone::Frost),
                    "link url",
                ),
                ClipKind::Secret => (
                    e.preview.clone(),
                    Icon::Text("SEC".into(), Tone::Caution),
                    "secret token",
                ),
                ClipKind::Code => (
                    e.preview.clone(),
                    Icon::Text("{}".into(), Tone::Go),
                    "code text",
                ),
                ClipKind::Text => (
                    e.preview.clone(),
                    Icon::Text("Tx".into(), Tone::Dim),
                    "text",
                ),
            };
            let mut sub = format!("{from}{}", crate::text::bytes(e.bytes));
            if e.pinned {
                sub.push_str(" · pinned");
            }
            if e.expires.is_some() {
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
/// focus. Workspace 10 is where agents put their windows.
pub fn windows(clients: &[Client], ctx: &Ctx) -> Vec<Item> {
    let mut order: Vec<i64> = vec![];
    for c in clients {
        if !order.contains(&c.workspace.id) {
            order.push(c.workspace.id);
        }
    }
    let mut out = vec![];
    for ws in order {
        let label = if ws == 10 {
            "Workspace 10 · agents".to_string()
        } else {
            format!("Workspace {ws}")
        };
        for c in clients.iter().filter(|c| c.workspace.id == ws) {
            let title = if c.title.is_empty() {
                c.class.clone()
            } else {
                c.title.clone()
            };
            let (meta, meta_tone) = if ws == ctx.workspace {
                ("HERE".to_string(), Some(Tone::Go))
            } else if ws == 10 {
                ("AGENT".to_string(), Some(Tone::Caution))
            } else {
                (format!("WS {ws}"), None)
            };
            out.push(
                Item::new(
                    format!("window:{}", c.class),
                    Source::Window,
                    one_line(&title, 120),
                )
                .sub(c.class.clone())
                .meta(meta, meta_tone)
                .icon(Icon::Named(c.class.to_lowercase()))
                .hay(format!("{} {}", c.class, c.initial_class))
                .section(label.clone())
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
                .private(),
            );
        }
    }
    out
}

pub fn symbols(syms: &[Symbol], order: &[usize], ctx: &Ctx) -> Vec<Item> {
    order
        .iter()
        .filter_map(|&i| syms.get(i))
        .map(|s| {
            let title = capitalize(&s.name);
            Item::new(format!("sym:{}", s.text), Source::Symbol, title)
                .sub(if s.emoji { "Emoji" } else { "Symbol" })
                .text_icon(&s.text, Tone::Fg)
                .hay(s.keywords.clone())
                .act(
                    if ctx.paste { "paste" } else { "copy" },
                    Key::Enter,
                    Action::Copy {
                        text: s.text.clone(),
                        paste: ctx.paste,
                    },
                )
                .act(
                    if ctx.paste { "copy only" } else { "paste" },
                    Key::CtrlEnter,
                    Action::Copy {
                        text: s.text.clone(),
                        paste: !ctx.paste,
                    },
                )
        })
        .collect()
}

pub fn notes(notes: &[Note], ctx: &Ctx) -> Vec<Item> {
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
            Item::new(format!("note:{}", n.id), Source::Note, title)
                .sub(format!(
                    "{} · {}{unread}",
                    n.app,
                    time::ago(n.at / 1000.0, ctx.now)
                ))
                .text_icon(&crate::item::initials(&n.app), Tone::Frost)
                .lamp((n.state == "unread").then_some(Tone::Frost))
                .hay(format!("{} {}", n.app, n.body))
                .act(
                    "open Telegraph",
                    Key::Enter,
                    Action::spawn(&[
                        paths::program("telegraph").display().to_string(),
                        "show".into(),
                    ]),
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

/// Hits in Logbook transcripts: (recording, line number, line).
pub fn transcripts(hits: &[(Recording, usize, String)], cfg: &Config) -> Vec<Item> {
    hits.iter()
        .filter_map(|(r, n, line)| {
            let path = r.transcript_path.clone()?;
            let kind = if r.kind.is_empty() {
                "Recording".to_string()
            } else {
                capitalize(&r.kind)
            };
            Some(
                Item::new(
                    format!("transcript:{path}:{n}"),
                    Source::Transcript,
                    line.clone(),
                )
                .sub(format!(
                    "{kind} {} · line {n}",
                    time::when(r.started, time::now())
                ))
                .text_icon("Lb", Tone::Stop)
                .act(
                    "open at this line",
                    Key::Enter,
                    Action::Terminal {
                        line: format!("{} +{n} {}", cfg.repos.editor, shell_quote(&path)),
                        dir: None,
                    },
                )
                .act(
                    "open the folder",
                    Key::CtrlEnter,
                    Action::spawn(&["xdg-open", &r.path]),
                )
                .private(),
            )
        })
        .collect()
}

/// The lamps' verbs for the mixed box.
pub struct Verbs<'a> {
    pub next_event: Option<&'a Event>,
    pub player: Option<&'a Player>,
    pub vpn: Option<(&'a str, bool)>,
    pub timetable: bool,
    pub telegraph: bool,
    pub switchyard: bool,
    pub lamproom: bool,
    pub paused: bool,
}

pub fn verbs(v: &Verbs, ctx: &Ctx) -> Vec<Item> {
    let prog = |n: &str| paths::program(n).display().to_string();
    let me = paths::sibling("concourse").display().to_string();
    let mut out = vec![];
    if v.timetable {
        let sub = match v.next_event {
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
                        argv: vec![prog("timetable"), "join".into()],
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
                        argv: vec![prog("timetable"), "focus".into(), "toggle".into()],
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
                Action::spawn(&[prog("tannoy"), "play-pause".into()]),
            )
            .private(),
        );
    }
    if let Some((profile, up)) = v.vpn {
        let (title, cmd): (String, Vec<String>) = if up {
            (
                format!("Disconnect the VPN ({profile})"),
                vec![prog("tablet"), "disconnect".into(), profile.into()],
            )
        } else {
            (
                format!("Connect the VPN ({profile})"),
                vec![prog("tablet"), "connect".into(), profile.into()],
            )
        };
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
                    Action::spawn(&[prog("telegraph"), "dnd".into(), "toggle".into()]),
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
                    Action::spawn(&[prog("yard"), "toggle".into(), "--center".into()]),
                ),
        );
    }
    if v.lamproom {
        out.push(
            Item::new("verb:theme-open", Source::Verb, "Open theme switcher")
                .sub("Lamproom · pick from 8 themes")
                .text_icon("\u{25d0}", Tone::Frost)
                .hay("theme palette colors dark light lamproom depot")
                .act(
                    "open",
                    Key::Enter,
                    Action::spawn(&[prog("lamproom"), "toggle".into(), "--center".into()]),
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
                    Action::spawn(&[prog("lamproom"), "theme".into(), id.as_str().into()]),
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

pub fn calc(text: &str) -> Option<Item> {
    let v = crate::calc::eval(text)?;
    let r = crate::calc::format(v);
    Some(
        Item::new("calc", Source::Calc, format!("= {r}"))
            .sub(format!("{} · Enter copies", text.trim()))
            .text_icon("=", Tone::Go)
            .act(
                "copy",
                Key::Enter,
                Action::Copy {
                    text: r.clone(),
                    paste: false,
                },
            )
            .act(
                "paste",
                Key::CtrlEnter,
                Action::Copy {
                    text: r,
                    paste: true,
                },
            ),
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
            it.icon = Icon::Text(String::new(), Tone::Dim);
            it
        })
        .collect()
}

pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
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
    let mut out = String::new();
    for b in s.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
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
            r#"[{"id":"kd","label":"kepler452b deploy","phase":"idle","last":{"outcome":"failed","at":160},"confirm":"none"},
               {"id":"rel","label":"switchyard release","phase":"idle","confirm":"always"}]"#,
        )
        .unwrap();
        let rows = yard_tasks(&t, None, &ctx(&cfg));
        assert_eq!(rows[0].lamp, Some(Tone::Stop));
        assert!(rows[0].boost > rows[1].boost);
        assert!(rows[0].action_for(Key::Ctrl('a')).is_some());
        assert!(matches!(rows[1].acts[0].action, Action::Again { .. }));
        let at = yard_tasks(&t, Some("fri 17:30"), &ctx(&cfg));
        match &at[0].acts[0].action {
            Action::Run { argv, .. } => {
                assert_eq!(&argv[1..], ["run", "kd", "--at", "fri", "17:30"])
            }
            a => panic!("{a:?}"),
        }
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
        let cfg = Config::default();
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
            player: None,
            vpn: None,
            timetable: false,
            telegraph: false,
            switchyard: false,
            lamproom: true,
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
}
