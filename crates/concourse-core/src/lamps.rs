//! The other Lamproom apps, read from the JSON their CLIs print: Switchyard
//! (`yard ls --json`, `yard summary`), Waybill (`waybill snapshot`),
//! Telegraph (`telegraph ls --json`), Timetable (`timetable agenda
//! --json`), Tannoy (`tannoy status --json`), Logbook (`logbook list
//! --json`) and Tablet (`tablet status --json`). Every field is optional:
//! an older or newer app still gives rows.

use serde::Deserialize;

// Switchyard

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct YardLast {
    pub outcome: String,
    pub at: f64,
    /// Seconds it took.
    pub duration: f64,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct YardGit {
    pub branch: String,
    pub dirty: u32,
    pub ahead: u32,
    pub behind: u32,
}

/// Scheduled runs that did not happen.
#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct YardOverdue {
    /// The first missed slot: "03:00", "Tue 03:00".
    pub label: String,
    pub why: String,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct YardTask {
    pub id: String,
    pub label: String,
    pub description: String,
    pub tags: Vec<String>,
    /// idle, queued, building, running, stopping...
    pub phase: String,
    /// Switchyard sends `{index, total, name}`; older ones sent words.
    #[serde(deserialize_with = "step_words")]
    pub step: Option<String>,
    pub message: Option<String>,
    /// Switchyard sends the matched line as `{text, file, line, ...}`.
    #[serde(deserialize_with = "error_words")]
    pub error: Option<String>,
    pub last: Option<YardLast>,
    pub confirm: String,
    pub dir: Option<String>,
    pub schedule: Option<String>,
    pub next_label: Option<String>,
    pub log: Option<String>,
    /// Its number key on the board, 1 first.
    pub pin: Option<i64>,
    pub heavy: bool,
    /// Put away on Switchyard's shelf.
    pub shelf: bool,
    /// A systemd timer Switchyard only watches.
    pub watched: bool,
    /// When the current phase began.
    pub since: f64,
    /// Bytes the run holds now.
    pub mem: Option<u64>,
    /// How long a good run usually takes, in seconds.
    pub typical: Option<f64>,
    /// Its place in the line, 0 first.
    pub queue_pos: Option<usize>,
    pub git: Option<YardGit>,
    /// The machine its run is on, when not here.
    pub place: Option<String>,
    pub next_run: Option<f64>,
    pub overdue: Option<YardOverdue>,
}

impl YardTask {
    pub fn failed(&self) -> bool {
        self.phase == "failed"
            || (self.idle() && self.last.as_ref().is_some_and(|l| l.outcome == "failed"))
    }

    pub fn idle(&self) -> bool {
        matches!(self.phase.as_str(), "" | "idle" | "ok" | "failed")
    }

    pub fn busy(&self) -> bool {
        !self.idle()
    }

    /// What the row says under the label.
    pub fn line(&self, now: f64) -> String {
        if self.busy() {
            let mut s = self.phase.clone();
            if let Some(st) = self.step.as_deref().filter(|s| !s.is_empty()) {
                s = format!("{s}: {st}");
            }
            return capitalize(&s);
        }
        match &self.last {
            Some(l) if l.outcome == "failed" => {
                let why = self
                    .error
                    .as_deref()
                    .or(l.message.as_deref())
                    .map(|m| format!(": {}", crate::text::one_line(m, 60)))
                    .unwrap_or_default();
                format!("Failed {}{why}", crate::time::ago(l.at, now))
            }
            Some(l) if l.outcome == "ok" => format!("Passed {}", crate::time::ago(l.at, now)),
            Some(l) if !l.outcome.is_empty() => {
                format!("{} {}", capitalize(&l.outcome), crate::time::ago(l.at, now))
            }
            _ => {
                if self.description.is_empty() {
                    "Never run".into()
                } else {
                    self.description.clone()
                }
            }
        }
    }
}

/// A step as words: "test (2 of 5)". Anything else reads as no step, so one
/// odd field never costs the whole task.
fn step_words<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    use serde_json::Value;
    Ok(match Value::deserialize(d)? {
        Value::String(s) => Some(s),
        Value::Object(o) => {
            let name = o.get("name").and_then(Value::as_str).unwrap_or_default();
            let at = o.get("index").and_then(Value::as_u64);
            let of = o.get("total").and_then(Value::as_u64);
            match (name.is_empty(), at, of) {
                (false, Some(i), Some(n)) if n > 1 => Some(format!("{name} ({i} of {n})")),
                (false, ..) => Some(name.to_string()),
                (true, Some(i), Some(n)) => Some(format!("{i} of {n}")),
                _ => None,
            }
        }
        _ => None,
    })
}

/// An error hit as its line of text.
fn error_words<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    use serde_json::Value;
    Ok(match Value::deserialize(d)? {
        Value::String(s) => Some(s),
        Value::Object(o) => o
            .get("text")
            .and_then(Value::as_str)
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty()),
        _ => None,
    })
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct YardRunning {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct YardRun {
    pub at: f64,
    pub ok: bool,
    pub duration_s: f64,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct YardJob {
    pub id: String,
    /// Oldest first.
    pub runs: Vec<YardRun>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct YardMachine {
    pub name: String,
    /// green, amber, red.
    pub lamp: String,
    pub tasks: usize,
    pub running: Vec<YardRunning>,
    pub jobs: Vec<YardJob>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct YardSummary {
    pub machines: Vec<YardMachine>,
}

impl YardSummary {
    /// What runs right now, on any machine: "picture-disc batch on hoarfrost".
    pub fn running(&self) -> Vec<String> {
        let mut out = vec![];
        for (i, m) in self.machines.iter().enumerate() {
            for r in &m.running {
                let label = if r.label.is_empty() { &r.id } else { &r.label };
                if i == 0 {
                    out.push(label.clone());
                } else {
                    out.push(format!("{label} on {}", m.name));
                }
            }
        }
        out
    }
}

// Waybill

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Card {
    pub uuid: String,
    pub title: String,
    pub project: Option<String>,
    pub priority: Option<String>,
    pub tags: Vec<String>,
    /// past, ready, yours, held, parked, done, doing.
    pub lane: String,
    pub blocked: bool,
    pub decision: bool,
}

impl Card {
    pub fn open(&self) -> bool {
        matches!(
            self.lane.as_str(),
            "ready" | "yours" | "doing" | "held" | "parked"
        )
    }

    pub fn short(&self) -> &str {
        self.uuid.get(..8).unwrap_or(&self.uuid)
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Snapshot {
    pub cards: Vec<Card>,
}

impl Snapshot {
    pub fn projects(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .cards
            .iter()
            .filter_map(|c| c.project.clone())
            .collect();
        v.sort();
        v.dedup();
        v
    }
}

/// A new task typed as `title words project:name +tag priority:H`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewTask {
    pub title: String,
    pub project: Option<String>,
    pub tags: Vec<String>,
    pub priority: Option<String>,
}

impl NewTask {
    pub fn parse(text: &str) -> NewTask {
        let mut t = NewTask::default();
        let mut words = vec![];
        for w in text.split_whitespace() {
            if let Some(p) = w
                .strip_prefix("project:")
                .or_else(|| w.strip_prefix("pro:"))
            {
                if !p.is_empty() {
                    t.project = Some(p.into());
                }
            } else if let Some(p) = w
                .strip_prefix("priority:")
                .or_else(|| w.strip_prefix("pri:"))
            {
                let p = p.to_uppercase();
                if matches!(p.as_str(), "H" | "M" | "L") {
                    t.priority = Some(p);
                }
            } else if let Some(tag) = w.strip_prefix('+').filter(|s| !s.is_empty()) {
                t.tags.push(tag.into());
            } else {
                words.push(w);
            }
        }
        t.title = words.join(" ");
        if let Some(first) = t.title.get(..1) {
            t.title = first.to_uppercase() + &t.title[1..];
        }
        t
    }

    /// `waybill add ...` arguments, after the program.
    pub fn argv(&self) -> Vec<String> {
        let mut a = vec!["add".to_string()];
        if let Some(p) = &self.project {
            a.push(format!("--project={p}"));
        }
        if let Some(p) = &self.priority {
            a.push(format!("--priority={p}"));
        }
        for t in &self.tags {
            a.push(format!("--tag={t}"));
        }
        a.push("--".into());
        a.push(self.title.clone());
        a
    }
}

// Telegraph

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Note {
    pub id: i64,
    pub app: String,
    pub summary: String,
    pub body: String,
    /// Milliseconds.
    pub at: f64,
    pub state: String,
    pub urgency: String,
    pub desktop_entry: Option<String>,
}

/// `!discord 2h words`: the first span is Telegraph's `--since`; every
/// other word must appear in the app's name, the summary or the body.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NoteQuery {
    pub since: Option<String>,
    pub words: Vec<String>,
}

impl NoteQuery {
    pub fn parse(text: &str) -> NoteQuery {
        let mut q = NoteQuery::default();
        for w in text.split_whitespace() {
            if q.since.is_none() && crate::time::span(w).is_some() {
                q.since = Some(w.to_string());
            } else {
                q.words.push(w.to_lowercase());
            }
        }
        q
    }

    pub fn matches(&self, n: &Note) -> bool {
        let hay = format!("{} {} {}", n.app, n.summary, n.body).to_lowercase();
        self.words.iter().all(|w| hay.contains(w.as_str()))
    }
}

// Timetable

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Event {
    pub title: String,
    pub start: f64,
    pub end: f64,
    pub all_day: bool,
    pub link: Option<String>,
    pub kind: Option<String>,
    pub location: Option<String>,
    pub own: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Day {
    pub date: String,
    pub events: Vec<Event>,
}

/// The event that matters now: one running with a link, else the next one
/// today (not your own time, not all day).
pub fn next_event(days: &[Day], now: f64) -> Option<&Event> {
    let events = days
        .iter()
        .flat_map(|d| d.events.iter())
        .filter(|e| !e.all_day && !e.own);
    let mut running = None;
    let mut next: Option<&Event> = None;
    for e in events {
        if e.start <= now && e.end > now {
            if e.link.is_some() && running.is_none() {
                running = Some(e);
            }
        } else if e.start > now && next.is_none_or(|n| e.start < n.start) {
            next = Some(e);
        }
    }
    running.or(next).filter(|e| e.start - now < 12.0 * 3600.0)
}

// Tannoy

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Track {
    pub title: String,
    pub artists: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Player {
    pub key: String,
    pub name: String,
    pub status: String,
    pub track: Track,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Tannoy {
    pub players: Vec<Player>,
    pub picked: Option<String>,
    pub hidden: bool,
}

impl Tannoy {
    /// The picked player, else the first playing, else the first.
    pub fn player(&self) -> Option<&Player> {
        self.picked
            .as_ref()
            .and_then(|k| self.players.iter().find(|p| &p.key == k))
            .or_else(|| self.players.iter().find(|p| p.status == "playing"))
            .or(self.players.first())
            .filter(|p| !p.track.title.is_empty())
    }
}

// Logbook

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Recording {
    pub kind: String,
    pub path: String,
    pub started: f64,
    pub length: f64,
    pub transcript: String,
    pub transcript_path: Option<String>,
}

/// Lines of a transcript that hold every word: (line number, the line).
pub fn transcript_hits(text: &str, words: &[String], limit: usize) -> Vec<(usize, String)> {
    let mut out = vec![];
    for (i, line) in text.lines().enumerate() {
        let l = line.to_lowercase();
        if !words.is_empty() && words.iter().all(|w| l.contains(w.as_str())) {
            out.push((
                i + 1,
                crate::text::one_line(line.trim_start_matches(['#', '*', '-', ' ']), 140),
            ));
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

// Tablet

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct VpnProfile {
    pub name: String,
    pub default: bool,
    pub phase: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Tablet {
    pub lamp: String,
    pub profiles: Vec<VpnProfile>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yard_lines() {
        let t: YardTask = serde_json::from_str(
            r#"{"id":"kepler-deploy","label":"kepler452b deploy","phase":"idle","last":{"outcome":"failed","at":0},"error":"wrangler exited 1"}"#,
        )
        .unwrap();
        assert!(t.failed());
        assert_eq!(t.line(14.0 * 60.0), "Failed 14 min ago: wrangler exited 1");
        let b: YardTask =
            serde_json::from_str(r#"{"id":"x","phase":"building","step":"3 of 7"}"#).unwrap();
        assert!(b.busy() && !b.failed());
        assert_eq!(b.line(0.0), "Building: 3 of 7");
    }

    #[test]
    fn yard_steps_and_errors_as_switchyard_sends_them() {
        let t: YardTask = serde_json::from_str(
            r#"{"id":"x","phase":"building","step":{"index":2,"total":5,"name":"test","attempt":1}}"#,
        )
        .unwrap();
        assert_eq!(t.line(0.0), "Building: test (2 of 5)");
        let f: YardTask = serde_json::from_str(
            r#"{"id":"y","phase":"idle","last":{"outcome":"failed","at":0},"error":{"index":4,"text":"error[E0308]: mismatched types","file":null,"line":null,"col":null,"matcher":"rust"}}"#,
        )
        .unwrap();
        assert_eq!(f.error.as_deref(), Some("error[E0308]: mismatched types"));
        let n: YardTask =
            serde_json::from_str(r#"{"id":"z","phase":"idle","step":null,"error":7}"#).unwrap();
        assert_eq!((n.step, n.error), (None, None));
    }

    #[test]
    fn yard_summary_running() {
        let s: YardSummary = serde_json::from_str(
            r#"{"machines":[{"name":"frostyarch","running":[{"id":"a","label":"picture-disc batch"}]},{"name":"hoarfrost","running":[{"id":"b","label":"det33 export"}]}]}"#,
        )
        .unwrap();
        assert_eq!(
            s.running(),
            vec!["picture-disc batch", "det33 export on hoarfrost"]
        );
    }

    #[test]
    fn new_task_words() {
        let t = NewTask::parse("trim elephant providers project:dot-files +desktop pri:h");
        assert_eq!(t.title, "Trim elephant providers");
        assert_eq!(t.project.as_deref(), Some("dot-files"));
        assert_eq!(t.tags, vec!["desktop"]);
        assert_eq!(t.priority.as_deref(), Some("H"));
        assert_eq!(
            t.argv(),
            vec![
                "add",
                "--project=dot-files",
                "--priority=H",
                "--tag=desktop",
                "--",
                "Trim elephant providers"
            ]
        );
    }

    #[test]
    fn note_queries() {
        let q = NoteQuery::parse("discord 2h build");
        assert_eq!(q.since.as_deref(), Some("2h"));
        let n = Note {
            app: "Discord".into(),
            summary: "Spammy".into(),
            body: "build 412 is up".into(),
            ..Note::default()
        };
        assert!(q.matches(&n));
        assert!(!NoteQuery::parse("slack").matches(&n));
    }

    #[test]
    fn the_next_event() {
        let days: Vec<Day> = serde_json::from_str(
            r#"[{"date":"d","events":[
            {"title":"Exercise","start":0,"end":100,"own":true},
            {"title":"Standup","start":200,"end":300,"link":"https://meet"},
            {"title":"Later","start":500,"end":600},
            {"title":"Holiday","start":0,"end":999,"all_day":true}]}]"#,
        )
        .unwrap();
        assert_eq!(next_event(&days, 50.0).unwrap().title, "Standup");
        assert_eq!(next_event(&days, 250.0).unwrap().title, "Standup");
        assert_eq!(next_event(&days, 350.0).unwrap().title, "Later");
        assert!(next_event(&days, 700.0).is_none());
    }

    #[test]
    fn tannoy_player() {
        let t: Tannoy = serde_json::from_str(
            r#"{"players":[{"key":"a","status":"paused","track":{"title":"One"}},{"key":"b","status":"playing","track":{"title":"Two"}}]}"#,
        )
        .unwrap();
        assert_eq!(t.player().unwrap().track.title, "Two");
    }

    #[test]
    fn transcript_lines() {
        let hits = transcript_hits(
            "# Intro\nwe ship the build friday\nnothing\n- Build review",
            &["build".into()],
            5,
        );
        assert_eq!(
            hits,
            vec![
                (2, "we ship the build friday".into()),
                (4, "Build review".into())
            ]
        );
    }
}
