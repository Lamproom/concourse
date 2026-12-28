//! The Switchyard screen: every task as a small tile, grouped by its first
//! tag, with what needs you (failed, missed, running, waiting) first.

use crate::item::{Item, Progress, Tone};
use crate::lamps::{YardJob, YardSummary, YardTask};
use crate::rows::{self, Ctx};
use crate::text::one_line;
use std::collections::HashMap;
use std::fmt::Write as _;

/// The first section: failed, missed, running and waiting tasks.
pub const NOW: &str = "Now";
/// Tasks with no tag.
pub const OTHER: &str = "Other";
/// Tasks put away on Switchyard's shelf.
pub const SHELF: &str = "Shelf";

/// Runs a tile shows at most.
const RUNS: usize = 8;

/// A machine Switchyard runs on, for the line over the tiles.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub name: String,
    pub tone: Tone,
    /// "1 running", "idle".
    pub says: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Screen {
    pub items: Vec<Item>,
    /// What each section's heading says at its right, by section.
    pub asides: Vec<(String, String)>,
    pub places: Vec<Place>,
}

/// How much a task needs you now: lower comes first in [`NOW`].
fn urgency(t: &YardTask) -> Option<u8> {
    if t.failed() {
        Some(0)
    } else if t.overdue.is_some() && t.idle() {
        Some(1)
    } else if t.busy() && !waiting(t) {
        Some(2)
    } else if t.busy() {
        Some(3)
    } else {
        None
    }
}

fn waiting(t: &YardTask) -> bool {
    matches!(t.phase.as_str(), "queued" | "waiting")
}

/// The section a task sits in when nothing about it is urgent.
fn group(t: &YardTask) -> String {
    if t.shelf {
        return SHELF.into();
    }
    t.tags
        .first()
        .filter(|s| !s.is_empty())
        .map_or(OTHER.into(), |s| rows::capitalize(s))
}

/// The tag's glyph, for the small square at a tile's left.
fn glyph(t: &YardTask) -> &'static str {
    let tag = t.tags.first().map(String::as_str).unwrap_or_default();
    match tag {
        "games" | "game" | "play" => "▶",
        "deploy" | "release" | "ship" => "↑",
        "checks" | "check" | "test" | "tests" => "✓",
        "scheduled" | "nightly" | "cron" => "◷",
        "build" | "builds" => "⚙",
        _ if t.schedule.is_some() => "◷",
        _ => "•",
    }
}

fn tone(t: &YardTask) -> Tone {
    if t.failed() {
        Tone::Stop
    } else if t.overdue.is_some() && t.idle() {
        Tone::Caution
    } else if waiting(t) {
        Tone::Frost
    } else if t.busy() {
        Tone::Caution
    } else if t.last.as_ref().is_some_and(|l| l.outcome == "ok") {
        Tone::Go
    } else {
        Tone::Dim
    }
}

/// "0.4s", "4.9s", "1:12", "1 h 05".
pub fn duration(s: f64) -> String {
    let s = s.max(0.0);
    if s < 10.0 {
        format!("{s:.1}s")
    } else if s < 60.0 {
        format!("{s:.0}s")
    } else if s < 3600.0 {
        let m = (s / 60.0).floor();
        format!("{m}:{:02}", (s - m * 60.0).floor() as u32)
    } else {
        let h = (s / 3600.0).floor();
        format!("{h} h {:02}", ((s - h * 3600.0) / 60.0).floor() as u32)
    }
}

/// "just now", "19m ago", "2h ago", "26d ago": short enough for a tile.
pub fn ago(t: f64, now: f64) -> String {
    let s = (now - t).max(0.0);
    if s < 45.0 {
        "just now".into()
    } else if s < 3600.0 {
        format!("{}m ago", (s / 60.0).round().max(1.0) as u64)
    } else if s < 86400.0 {
        format!("{}h ago", (s / 3600.0).floor() as u64)
    } else {
        format!("{}d ago", (s / 86400.0).round() as u64)
    }
}

fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// The line under a tile's name.
fn hint(t: &YardTask, now: f64) -> (String, Option<Tone>) {
    if waiting(t) {
        let at = match (t.phase.as_str(), t.queue_pos) {
            ("queued", Some(p)) => format!("Queued, {} in line", ordinal(p + 1)),
            ("queued", None) => "Queued".into(),
            _ => "Waiting for room".into(),
        };
        return (at, Some(Tone::Frost));
    }
    if t.busy() {
        let mut s = rows::capitalize(&t.phase);
        // The step's name only: "(2 of 5)" is the line along the bottom.
        if let Some(st) = t.step.as_deref().filter(|s| !s.is_empty()) {
            let name = st.split(" (").next().unwrap_or(st);
            s = format!("{s}: {name}");
        }
        if t.since > 0.0 {
            s.push_str(&format!(" · {}", duration(now - t.since)));
            if let Some(ty) = t.typical.filter(|ty| *ty >= 1.0) {
                s.push_str(&format!(" of ~{}", duration(ty)));
            }
        }
        // Where it runs is in the foot.
        return (s, Some(Tone::Caution));
    }
    if t.failed() {
        let at = t.last.as_ref().map_or(t.since, |l| l.at);
        let why = t
            .error
            .as_deref()
            .or(t.last.as_ref().and_then(|l| l.message.as_deref()))
            .or(t.message.as_deref())
            .map(|m| format!(": {}", one_line(m, 60)))
            .unwrap_or_default();
        let when = if at > 0.0 {
            format!(" {}", ago(at, now))
        } else {
            String::new()
        };
        return (format!("Failed{when}{why}"), Some(Tone::Stop));
    }
    if let Some(o) = &t.overdue {
        let why = if o.why.is_empty() {
            String::new()
        } else {
            format!(": {}", one_line(&o.why, 60))
        };
        return (format!("Missed {}{why}", o.label), Some(Tone::Caution));
    }
    match &t.last {
        Some(l) if l.outcome == "ok" && l.duration > 0.0 => (
            format!("Passed {} · {}", ago(l.at, now), duration(l.duration)),
            None,
        ),
        Some(l) if l.outcome == "ok" => (format!("Passed {}", ago(l.at, now)), None),
        Some(l) if !l.outcome.is_empty() => (
            format!("{} {}", rows::capitalize(&l.outcome), ago(l.at, now)),
            None,
        ),
        Some(_) => (t.line(now), None),
        None => ("Never run".into(), None),
    }
}

/// Top right: a schedule, its guard, what it is.
fn corner(t: &YardTask) -> String {
    if t.busy()
        && let Some(m) = t.mem.filter(|m| *m > 0)
    {
        return crate::text::bytes(m).replace(".0 ", " ").replace(' ', "");
    }
    if let Some(n) = t.next_label.as_deref().filter(|n| !n.is_empty()) {
        return n.into();
    }
    if t.watched || t.schedule.as_deref().is_some_and(|s| s.ends_with(".timer")) {
        return "timer".into();
    }
    if !t.confirm.is_empty() && t.confirm != "none" {
        return "asks".into();
    }
    if t.heavy {
        return "heavy".into();
    }
    String::new()
}

/// Bottom right: where the run is, or the repo's branch and how far it is
/// from its remote.
fn foot(t: &YardTask) -> (String, Option<Tone>) {
    if let Some(p) = t.place.as_deref() {
        return (format!("on {p}"), Some(Tone::Frost));
    }
    let Some(g) = t.git.as_ref().filter(|g| !g.branch.is_empty()) else {
        return (String::new(), None);
    };
    let mut s = String::with_capacity(g.branch.len() + 18);
    s.push_str(&g.branch);
    if g.dirty > 0 {
        let _ = write!(s, " ●{}", g.dirty);
    }
    if g.ahead > 0 {
        let _ = write!(s, " ↑{}", g.ahead);
    }
    if g.behind > 0 {
        let _ = write!(s, " ↓{}", g.behind);
    }
    (s, (g.dirty > 0).then_some(Tone::Caution))
}

/// The last runs as bars: taller took longer, against the longest shown.
fn runs_for_job(job: Option<&YardJob>) -> Vec<(f64, bool)> {
    let Some(job) = job else {
        return vec![];
    };
    let last = &job.runs[job.runs.len().saturating_sub(RUNS)..];
    let longest = last.iter().map(|r| r.duration_s).fold(0.0, f64::max);
    last.iter()
        .map(|r| {
            let h = if longest > 0.0 {
                (r.duration_s.max(0.0) / longest).sqrt()
            } else {
                1.0
            };
            (0.3 + 0.7 * h, r.ok)
        })
        .collect()
}

fn progress(t: &YardTask, now: f64) -> Option<Progress> {
    if waiting(t) {
        return Some(Progress::Waiting);
    }
    if !t.busy() {
        return None;
    }
    // Without a usual length, a run that has started shows a little way in.
    let part = match t.typical.filter(|ty| *ty > 0.0) {
        Some(ty) if t.since > 0.0 => ((now - t.since) / ty).clamp(0.02, 0.97),
        _ => 0.05,
    };
    Some(Progress::Part(part))
}

/// "1 running", "idle", for the line over the tiles.
fn places(summary: Option<&YardSummary>, tasks: &[YardTask]) -> Vec<Place> {
    let Some(s) = summary else {
        return vec![];
    };
    s.machines
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let running = m.running.len();
            // Only this machine's line is known here.
            let queued = if i == 0 {
                tasks.iter().filter(|t| waiting(t)).count()
            } else {
                0
            };
            let says = match (running, queued) {
                (0, 0) => "idle".to_string(),
                (r, 0) => format!("{r} running"),
                (0, q) => format!("{q} queued"),
                (r, q) => format!("{r} running · {q} queued"),
            };
            let tone = match m.lamp.as_str() {
                "red" => Tone::Stop,
                "amber" | "yellow" => Tone::Caution,
                "green" => Tone::Go,
                _ => Tone::Dim,
            };
            Place {
                name: m.name.clone(),
                tone,
                says,
            }
        })
        .collect()
}

/// What the line over the tiles says at its right: "1 failed · 50 tasks".
pub fn note(tasks: &[YardTask]) -> (String, Tone) {
    let failed = tasks.iter().filter(|t| t.failed()).count();
    let n = tasks.len();
    let all = format!("{n} task{}", if n == 1 { "" } else { "s" });
    if failed > 0 {
        (format!("{failed} failed · {all}"), Tone::Stop)
    } else {
        (all, Tone::Dim)
    }
}

/// The screen: [`NOW`] first, then a section per tag (those with number
/// keys first, by their lowest key), [`OTHER`] and [`SHELF`] last.
pub fn screen(tasks: &[YardTask], summary: Option<&YardSummary>, ctx: &Ctx) -> Screen {
    let mut base: Vec<Option<Item>> = rows::yard_tasks(tasks, None, ctx)
        .into_iter()
        .map(Some)
        .collect();
    let mut job_map: HashMap<&str, &YardJob> = HashMap::new();
    if let Some(m) = summary.and_then(|s| s.machines.first()) {
        for j in &m.jobs {
            job_map.entry(j.id.as_str()).or_insert(j);
        }
    }
    let mut now_: Vec<(u8, usize)> = vec![];
    let mut groups: Vec<(String, Vec<usize>)> = vec![];
    for (i, t) in tasks.iter().enumerate() {
        if let Some(u) = urgency(t) {
            now_.push((u, i));
            continue;
        }
        let g = group(t);
        match groups.iter_mut().find(|(name, _)| *name == g) {
            Some((_, v)) => v.push(i),
            None => groups.push((g, vec![i])),
        }
    }
    now_.sort_by_key(|(u, i)| (*u, *i));
    let key = |i: &usize| tasks[*i].pin.filter(|p| *p > 0).unwrap_or(i64::MAX);
    for (_, v) in groups.iter_mut() {
        v.sort_by_key(|i| (key(i), *i));
    }
    let last = |g: &str| match g {
        OTHER => 1,
        SHELF => 2,
        _ => 0,
    };
    // Stable: tags keep Switchyard's order among equals.
    groups.sort_by_key(|(g, v)| (last(g), v.iter().map(key).min().unwrap_or(i64::MAX)));

    let mut items = Vec::with_capacity(tasks.len());
    let mut asides = Vec::with_capacity(groups.len() + 1);
    let mut put = |section: &str, i: usize| {
        let t = &tasks[i];
        let (hint, hint_tone) = hint(t, ctx.now);
        let (foot, foot_tone) = foot(t);
        let tone = tone(t);
        let mut it = base[i]
            .take()
            .unwrap()
            .section(section.to_string())
            .text_icon(glyph(t), tone);
        if let Some(p) = t.pin.filter(|p| (1..=9).contains(p)) {
            it.keys = vec![p.to_string()];
        }
        let name = it.title.clone();
        let more = crate::item::TileMore {
            corner: corner(t),
            hint_tone,
            foot,
            foot_tone,
            runs: runs_for_job(job_map.get(t.id.as_str()).copied()),
            progress: progress(t, ctx.now),
            edge: match tone {
                Tone::Dim => None,
                t => Some(t),
            },
        };
        items.push(it.small_tile(&name, &hint, more));
    };
    if !now_.is_empty() {
        let mut counts = [0usize; 4];
        for &(u, i) in &now_ {
            if (u as usize) < counts.len() {
                counts[u as usize] += 1;
            }
            put(NOW, i);
        }
        let labels = ["failed", "missed", "running", "waiting"];
        let mut aside = String::new();
        for (n, w) in counts.into_iter().zip(labels) {
            if n > 0 {
                if !aside.is_empty() {
                    aside.push_str(" · ");
                }
                let _ = write!(aside, "{n} {w}");
            }
        }
        asides.push((NOW.to_string(), aside));
    }
    for (g, v) in &groups {
        for i in v {
            put(g, *i);
        }
        let pinned = v
            .iter()
            .any(|i| tasks[*i].pin.is_some_and(|p| (1..=9).contains(&p)));
        let next = v
            .iter()
            .filter_map(|i| Some((tasks[*i].next_run?, &tasks[*i])))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let n = v.len();
        let aside = if pinned {
            "a number key runs its task".to_string()
        } else if let Some((_, t)) = next {
            let label = if t.label.is_empty() { &t.id } else { &t.label };
            format!(
                "next: {label} {}",
                t.next_label.as_deref().unwrap_or_default()
            )
        } else {
            format!("{n} task{}", if n == 1 { "" } else { "s" })
        };
        asides.push((g.clone(), aside.trim_end().to_string()));
    }
    Screen {
        items,
        asides,
        places: places(summary, tasks),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::item::Key;

    fn ctx(cfg: &Config) -> Ctx<'_> {
        Ctx {
            now: 10_000.0,
            config: cfg,
            workspace: 1,
            paste: true,
        }
    }

    fn tasks() -> Vec<YardTask> {
        serde_json::from_str(
            r#"[
            {"id":"vuln","label":"broker govulncheck","tags":["checks"],"phase":"idle","last":{"outcome":"ok","at":9000,"duration":4.3},"schedule":"mon 09:30","next_run":20000,"next_label":"09:30"},
            {"id":"drift","label":"plos drift","tags":["checks"],"phase":"idle","last":{"outcome":"failed","at":4000},"error":{"text":"2 tables differ"}},
            {"id":"backup","label":"home backup","tags":["scheduled"],"phase":"running","since":9928,"typical":100,"mem":2254857830},
            {"id":"deck","label":"forge deck test","tags":["deploy"],"phase":"queued","queue_pos":1,"heavy":true},
            {"id":"etb","label":"ETB","tags":["games"],"phase":"idle","pin":2,"git":{"branch":"master","dirty":0}},
            {"id":"det33","label":"det33","tags":["games"],"phase":"idle","pin":1,"git":{"branch":"master","dirty":3,"ahead":1}},
            {"id":"wall","label":"rotate wallpaper","phase":"idle"},
            {"id":"old","label":"old thing","tags":["games"],"phase":"idle","shelf":true}
            ]"#,
        )
        .unwrap()
    }

    fn summary() -> YardSummary {
        serde_json::from_str(
            r#"{"machines":[
              {"name":"frostyarch","lamp":"red","running":[{"id":"backup","label":"home backup"}],
               "jobs":[{"id":"vuln","runs":[{"at":1,"ok":true,"duration_s":4},{"at":2,"ok":false,"duration_s":16}]}]},
              {"name":"rime","lamp":"green","running":[]}]}"#,
        )
        .unwrap()
    }

    #[test]
    fn what_needs_you_comes_first_then_tags_with_keys() {
        let cfg = Config::default();
        let s = screen(&tasks(), Some(&summary()), &ctx(&cfg));
        let order: Vec<(&str, &str)> = s
            .items
            .iter()
            .map(|i| (i.section.as_deref().unwrap(), i.title.as_str()))
            .collect();
        assert_eq!(
            order,
            [
                (NOW, "plos drift"),
                (NOW, "home backup"),
                (NOW, "forge deck test"),
                ("Games", "det33"),
                ("Games", "ETB"),
                ("Checks", "broker govulncheck"),
                (OTHER, "rotate wallpaper"),
                (SHELF, "old thing"),
            ]
        );
        assert_eq!(
            s.asides[0],
            (NOW.into(), "1 failed · 1 running · 1 waiting".into())
        );
        assert_eq!(s.asides[1].1, "a number key runs its task");
        assert_eq!(s.asides[2].1, "next: broker govulncheck 09:30");
        assert_eq!(s.asides[3].1, "1 task");
    }

    #[test]
    fn tiles_say_how_each_task_stands() {
        let cfg = Config::default();
        let s = screen(&tasks(), Some(&summary()), &ctx(&cfg));
        let more = |title: &str| {
            let it = s.items.iter().find(|i| i.title == title).unwrap();
            let t = it.tile.clone().unwrap();
            (t.hint, t.more.unwrap(), it.keys.clone())
        };
        let (hint, m, _) = more("plos drift");
        assert_eq!(hint, "Failed 1h ago: 2 tables differ");
        assert_eq!((m.edge, m.hint_tone), (Some(Tone::Stop), Some(Tone::Stop)));
        let (hint, m, _) = more("home backup");
        assert_eq!(hint, "Running · 1:12 of ~1:40");
        assert_eq!(m.corner, "2.1GB");
        assert!(matches!(m.progress, Some(Progress::Part(p)) if (p - 0.72).abs() < 1e-9));
        let (hint, m, _) = more("forge deck test");
        assert_eq!(hint, "Queued, 2nd in line");
        assert_eq!(
            (m.corner.as_str(), m.progress),
            ("heavy", Some(Progress::Waiting))
        );
        let (hint, m, keys) = more("det33");
        assert_eq!(hint, "Never run");
        assert_eq!(keys, ["1"]);
        assert_eq!(
            (m.foot.as_str(), m.foot_tone),
            ("master ●3 ↑1", Some(Tone::Caution))
        );
        let (hint, m, _) = more("broker govulncheck");
        assert_eq!(hint, "Passed 17m ago · 4.3s");
        assert_eq!(m.corner, "09:30");
        assert_eq!(m.runs.len(), 2);
        assert!(m.runs[0].0 < m.runs[1].0 && m.runs[0].1 && !m.runs[1].1);
    }

    #[test]
    fn tiles_keep_the_rows_keys() {
        let cfg = Config::default();
        let s = screen(&tasks(), Some(&summary()), &ctx(&cfg));
        let failed = &s.items[0];
        assert!(failed.action_for(Key::Enter).is_some());
        assert!(failed.action_for(Key::Ctrl('a')).is_some());
        assert!(s.items[1].action_for(Key::Ctrl('s')).is_some());
    }

    #[test]
    fn places_and_the_note() {
        let cfg = Config::default();
        let s = screen(&tasks(), Some(&summary()), &ctx(&cfg));
        assert_eq!(
            s.places,
            [
                Place {
                    name: "frostyarch".into(),
                    tone: Tone::Stop,
                    says: "1 running · 1 queued".into()
                },
                Place {
                    name: "rime".into(),
                    tone: Tone::Go,
                    says: "idle".into()
                }
            ]
        );
        assert_eq!(note(&tasks()), ("1 failed · 8 tasks".into(), Tone::Stop));
        assert!(screen(&tasks(), None, &ctx(&cfg)).places.is_empty());
    }

    #[test]
    fn durations() {
        assert_eq!(duration(0.08), "0.1s");
        assert_eq!(duration(19.9), "20s");
        assert_eq!(duration(72.0), "1:12");
        assert_eq!(duration(13316.6), "3 h 41");
        assert_eq!(ordinal(1), "1st");
        assert_eq!(ordinal(12), "12th");
        assert_eq!(ordinal(23), "23rd");
    }
}
