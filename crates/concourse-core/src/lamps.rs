//! The other Lamproom apps, read from the JSON their CLIs print: Switchyard
//! (`yard ls --json`, `yard summary`), Waybill (`waybill snapshot`),
//! Telegraph (`telegraph ls --json`), Timetable (`timetable agenda
//! --json`), Tannoy (`tannoy status --json`), Logbook (`logbook list
//! --json`) and Tablet (`tablet status --json`). Every field is optional:
//! an older or newer app still gives rows.

use crate::item::Tone;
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
    /// The guard on a run: none, hold or type.
    pub confirm: String,
    /// The same, on stopping it.
    pub stop_confirm: String,
    /// Its schedule waits for `yard approve`.
    pub approval: Option<serde::de::IgnoredAny>,
    /// When its machine was last heard from, while it does not answer.
    pub unreachable: Option<f64>,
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
    /// Failed, and nobody has acknowledged it: an acknowledged one is idle
    /// again, whatever its last run says.
    pub fn failed(&self) -> bool {
        matches!(self.phase.as_str(), "failed" | "seen") && self.unreachable.is_none()
    }

    pub fn idle(&self) -> bool {
        matches!(self.phase.as_str(), "" | "idle" | "ok" | "failed" | "seen")
    }

    pub fn waiting(&self) -> bool {
        matches!(self.phase.as_str(), "queued" | "waiting")
    }

    /// The color Switchyard's own board gives it.
    pub fn tone(&self) -> Tone {
        if self.unreachable.is_some() {
            Tone::Dim
        } else if self.failed() {
            Tone::Stop
        } else if self.idle() && self.overdue.is_some() {
            Tone::Violet
        } else if (self.idle() && self.approval.is_some())
            || self.waiting()
            || self.phase == "building"
        {
            Tone::Caution
        } else if self.busy() {
            Tone::Frost
        } else if self.phase == "ok" {
            Tone::Go
        } else {
            Tone::Dim
        }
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
    use serde::de::{IgnoredAny, MapAccess, Visitor};
    struct StepVisitor;
    impl<'de> Visitor<'de> for StepVisitor {
        type Value = Option<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a step string or object")
        }
        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(v.to_string()))
        }
        fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut name: Option<String> = None;
            let mut at: Option<u64> = None;
            let mut of: Option<u64> = None;
            while let Some(k) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                match k.as_ref() {
                    "name" => name = opt_str_or_ignore(&mut map)?,
                    "index" => at = opt_u64_or_ignore(&mut map)?,
                    "total" => of = opt_u64_or_ignore(&mut map)?,
                    _ => {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
            }
            let name = name.unwrap_or_default();
            Ok(match (name.is_empty(), at, of) {
                (false, Some(i), Some(n)) if n > 1 => Some(format!("{name} ({i} of {n})")),
                (false, ..) => Some(name),
                (true, Some(i), Some(n)) => Some(format!("{i} of {n}")),
                _ => None,
            })
        }
    }
    d.deserialize_any(StepVisitor)
}

fn opt_str_or_ignore<'de, A: serde::de::MapAccess<'de>>(
    map: &mut A,
) -> Result<Option<String>, A::Error> {
    struct OptStr;
    impl<'de> serde::de::Visitor<'de> for OptStr {
        type Value = Option<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("optional string")
        }
        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(v.to_string()))
        }
        fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<S: serde::de::SeqAccess<'de>>(
            self,
            mut seq: S,
        ) -> Result<Self::Value, S::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut m: M,
        ) -> Result<Self::Value, M::Error> {
            while m
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(None)
        }
    }
    struct Wrap(Option<String>);
    impl<'de> Deserialize<'de> for Wrap {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            Ok(Wrap(d.deserialize_any(OptStr)?))
        }
    }
    Ok(map.next_value::<Wrap>()?.0)
}

fn opt_u64_or_ignore<'de, A: serde::de::MapAccess<'de>>(
    map: &mut A,
) -> Result<Option<u64>, A::Error> {
    struct OptU64;
    impl<'de> serde::de::Visitor<'de> for OptU64 {
        type Value = Option<u64>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("optional integer")
        }
        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
            Ok(u64::try_from(v).ok())
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<S: serde::de::SeqAccess<'de>>(
            self,
            mut seq: S,
        ) -> Result<Self::Value, S::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut m: M,
        ) -> Result<Self::Value, M::Error> {
            while m
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(None)
        }
    }
    struct Wrap(Option<u64>);
    impl<'de> Deserialize<'de> for Wrap {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            Ok(Wrap(d.deserialize_any(OptU64)?))
        }
    }
    Ok(map.next_value::<Wrap>()?.0)
}

/// An error hit as its line of text.
fn error_words<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    use serde::de::{IgnoredAny, MapAccess, Visitor};
    struct ErrVisitor;
    impl<'de> Visitor<'de> for ErrVisitor {
        type Value = Option<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an error string or object")
        }
        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(v.to_string()))
        }
        fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut text = None;
            while let Some(k) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                if k == "text" {
                    text = opt_str_or_ignore(&mut map)?;
                } else {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()))
        }
    }
    d.deserialize_any(ErrVisitor)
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
pub struct Notif {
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
pub struct NotifQuery {
    pub since: Option<String>,
    pub words: Vec<String>,
}

impl NotifQuery {
    pub fn parse(text: &str) -> NotifQuery {
        let mut q = NotifQuery::default();
        for w in text.split_whitespace() {
            if q.since.is_none() && crate::time::span(w).is_some() {
                q.since = Some(w.to_string());
            } else {
                q.words.push(w.to_lowercase());
            }
        }
        q
    }

    pub fn matches(&self, n: &Notif) -> bool {
        if self.words.is_empty() {
            return true;
        }
        self.words.iter().all(|w| {
            crate::docs::contains_lower(&n.app, w.as_str())
                || crate::docs::contains_lower(&n.summary, w.as_str())
                || crate::docs::contains_lower(&n.body, w.as_str())
        })
    }
}

// Timetable

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Event {
    pub uid: String,
    pub title: String,
    pub start: f64,
    pub end: f64,
    pub all_day: bool,
    pub link: Option<String>,
    pub kind: Option<String>,
    pub location: Option<String>,
    pub own: bool,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Day {
    pub date: String,
    pub events: Vec<Event>,
}

impl Event {
    /// What `timetable join --key` calls it, when it has a link to join.
    pub fn join_key(&self) -> Option<String> {
        (self.link.is_some() && !self.uid.is_empty())
            .then(|| format!("{}@{}", self.uid, self.start as i64))
    }
}

/// The event that matters now: one running with a link, else the next one
/// today (not your own time, not all day).
pub fn next_event(days: &[Day], now: f64) -> Option<&Event> {
    next_of(days, now, |_| true)
}

/// The meeting `timetable join` would open: running or next, with a link.
pub fn next_join(days: &[Day], now: f64) -> Option<&Event> {
    next_of(days, now, |e| e.link.is_some())
}

fn next_of(days: &[Day], now: f64, want: impl Fn(&Event) -> bool) -> Option<&Event> {
    let events = days
        .iter()
        .flat_map(|d| d.events.iter())
        .filter(|e| !e.all_day && !e.own && want(e));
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
    /// Its MPRIS name, which `active` names.
    pub bus: String,
    pub name: String,
    pub status: String,
    pub track: Track,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Tannoy {
    pub players: Vec<Player>,
    /// The bus of the player its keys go to.
    pub active: Option<String>,
    pub picked: Option<String>,
    pub hidden: bool,
}

impl Tannoy {
    /// The player `tannoy play-pause` acts on. Older Tannoys do not say
    /// which: the picked one, else the first playing, else the first.
    pub fn player(&self) -> Option<&Player> {
        self.active
            .as_ref()
            .and_then(|b| self.players.iter().find(|p| &p.bus == b))
            .or_else(|| {
                let k = self.picked.as_ref()?;
                self.players.iter().find(|p| &p.key == k)
            })
            .or_else(|| self.players.iter().find(|p| p.status == "playing"))
            .or(self.players.first())
            .filter(|p| !p.track.title.is_empty())
    }
}

// Logbook

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct MeetingMark {
    pub id: Option<String>,
    pub at: f64,
    pub kind: Option<String>,
    pub note: Option<String>,
}

struct RawMark(MeetingMark);

impl<'de> Deserialize<'de> for RawMark {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{IgnoredAny, MapAccess, Visitor};
        struct MarkVisitor;
        impl<'de> Visitor<'de> for MarkVisitor {
            type Value = RawMark;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a timestamp number or mark object")
            }
            fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> {
                Ok(RawMark(MeetingMark {
                    at: v,
                    ..Default::default()
                }))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                self.visit_f64(v as f64)
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                self.visit_f64(v as f64)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut m = MeetingMark::default();
                while let Some(k) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    match k.as_ref() {
                        "id" => m.id = map.next_value()?,
                        "at" => m.at = map.next_value()?,
                        "kind" => m.kind = map.next_value()?,
                        "note" => m.note = map.next_value()?,
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(RawMark(m))
            }
        }
        d.deserialize_any(MarkVisitor)
    }
}

fn deserialize_marks<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<MeetingMark>, D::Error> {
    let raw = Vec::<RawMark>::deserialize(d)?;
    Ok(raw.into_iter().map(|r| r.0).collect())
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct LiveMeeting {
    pub dir: String,
    pub started: f64,
    pub chunk: u32,
    pub chunk_path: String,
    #[serde(deserialize_with = "deserialize_marks")]
    pub marks: Vec<MeetingMark>,
    pub mark_notes: Vec<Option<String>>,
    pub mark_entries: Vec<MeetingMark>,
    pub source: String,
    pub stopping: bool,
    pub title: Option<String>,
    pub calendar_summary: Option<String>,
}

impl LiveMeeting {
    pub fn mark_entries(&self) -> Vec<MeetingMark> {
        if !self.mark_entries.is_empty() {
            return self.mark_entries.clone();
        }
        self.marks
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let mut out = m.clone();
                if out.note.is_none() {
                    out.note = self.mark_notes.get(i).cloned().flatten();
                }
                out
            })
            .collect()
    }
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct LiveScreen {
    pub path: String,
    pub started: f64,
    pub phase: String,
    pub geometry: String,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct LogbookJob {
    pub dir: String,
    pub state: String,
    pub kind: String,
    pub runner: Option<String>,
    pub done: u32,
    pub total: u32,
    pub done_secs: f64,
    pub total_secs: f64,
    pub behind: Option<String>,
    pub error: Option<String>,
}

impl LogbookJob {
    pub fn percent(&self) -> Option<u32> {
        if self.total_secs > 0.0 {
            Some(((self.done_secs / self.total_secs).clamp(0.0, 1.0) * 100.0).round() as u32)
        } else if self.total > 0 {
            Some(((self.done as f64 / self.total as f64).clamp(0.0, 1.0) * 100.0).round() as u32)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct MicUser {
    pub name: String,
    pub app: String,
    pub binary: String,
    pub source: String,
    pub ours: bool,
    pub dictation: bool,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Recording {
    pub kind: String,
    pub path: String,
    pub title: Option<String>,
    pub started: f64,
    pub length: f64,
    pub chunks: u32,
    pub marks: u32,
    pub noted_marks: u32,
    pub transcript: String,
    pub transcript_path: Option<String>,
    pub brief: String,
    pub brief_path: Option<String>,
    pub followups: u32,
    pub sync_note_target: Option<String>,
    pub bytes: u64,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct LogbookStatus {
    pub version: String,
    pub now: f64,
    pub lamp: String,
    pub meeting: Option<LiveMeeting>,
    pub screen: Option<LiveScreen>,
    pub dictation: String,
    pub mic: Vec<MicUser>,
    pub jobs: Vec<LogbookJob>,
    pub brief_jobs: Vec<LogbookJob>,
    pub recordings: Vec<Recording>,
    pub dnd_held: bool,
}

impl LogbookStatus {
    pub fn other_mic(&self) -> Option<&MicUser> {
        self.mic.iter().find(|u| !u.ours && !u.dictation)
    }

    pub fn job_for(&self, path: &str) -> Option<&LogbookJob> {
        self.jobs
            .iter()
            .find(|j| j.dir == path)
            .or_else(|| self.brief_jobs.iter().find(|j| j.dir == path))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogbookFilter {
    #[default]
    All,
    Live,
    Meetings,
    Marks,
    Brief,
    Screen,
}

impl LogbookFilter {
    pub const ALL: [LogbookFilter; 6] = [
        Self::All,
        Self::Live,
        Self::Meetings,
        Self::Marks,
        Self::Brief,
        Self::Screen,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Live => "Live",
            Self::Meetings => "Meetings",
            Self::Marks => "With Marks",
            Self::Brief => "With Brief",
            Self::Screen => "Screen",
        }
    }

    pub fn matches_rec(self, r: &Recording) -> bool {
        match self {
            Self::All => true,
            Self::Live => false,
            Self::Meetings => r.kind == "meeting" || r.kind.is_empty(),
            Self::Marks => r.marks > 0,
            Self::Brief => r.brief_path.is_some(),
            Self::Screen => r.kind == "screen",
        }
    }
}

/// Reads `marks.json` inside a meeting directory (handles legacy bare floats
/// and entries without `id`, `kind`, or `note`).
pub fn read_meeting_marks(dir: &std::path::Path) -> Vec<MeetingMark> {
    let Ok(text) = std::fs::read_to_string(dir.join("marks.json")) else {
        return vec![];
    };
    let mut marks: Vec<MeetingMark> = serde_json::from_str::<Vec<RawMark>>(&text)
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.0)
        .filter(|m| m.at.is_finite() && m.at >= 0.0)
        .collect();
    marks.sort_by(|a, b| a.at.total_cmp(&b.at));
    marks
}

fn is_voxtype_preamble(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("Loading audio file:")
        || t.starts_with("Audio format:")
        || (t.starts_with("Processing ") && t.contains(" samples (") && t.ends_with("..."))
}

/// Lazy iterator over non-preamble transcript lines.
pub fn clean_transcript_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter(|line| !is_voxtype_preamble(line))
}

/// Strips voxtype stdout preamble lines (`Loading audio file:`, `Audio format:`,
/// `Processing ... samples (...)...`) so legacy transcripts read cleanly.
pub fn clean_transcript(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in clean_transcript_lines(text).enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

/// Bounded cleaned transcript excerpt for preview and agent formatting.
pub fn clean_transcript_excerpt(text: &str, max_lines: usize, max_chars: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max_chars.saturating_add(16)));
    let mut lines = clean_transcript_lines(text).skip_while(|l| l.trim().is_empty());
    let mut more = false;
    for i in 0..max_lines {
        let Some(line) = lines.next() else {
            break;
        };
        if i > 0 {
            out.push('\n');
        }
        out.push_str(line);
        if i + 1 == max_lines {
            more = lines.any(|l| !l.trim().is_empty());
        }
    }
    let lead = out.len() - out.trim_start().len();
    if lead > 0 {
        out.drain(..lead);
    }
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    if let Some((idx, _)) = out.char_indices().nth(max_chars) {
        out.truncate(idx);
        out.push_str("\n...");
    } else if more && !out.is_empty() {
        out.push_str("\n...");
    }
    out
}

/// Resolves the best human title for a recording: persisted `meta.json` title,
/// then an overlapping Timetable event, then a clean date fallback.
pub fn resolve_meeting_title(r: &Recording, days: &[Day]) -> String {
    if r.kind == "screen" {
        return format!("Screen capture \u{b7} {}", crate::time::date(r.started));
    }
    if let Some(t) = r.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return t.to_string();
    }
    let window = 15.0 * 60.0;
    let mut near: Option<&Event> = None;
    for e in days.iter().flat_map(|d| d.events.iter()) {
        if e.all_day || e.own || e.title.trim().is_empty() {
            continue;
        }
        if e.start <= r.started && e.end > r.started {
            return e.title.clone();
        }
        if near.is_none() && (e.start - r.started).abs() <= window {
            near = Some(e);
        }
    }
    if let Some(e) = near {
        return e.title.clone();
    }
    format!(
        "Meeting \u{b7} {} {}",
        crate::time::date(r.started),
        crate::time::clock(r.started)
    )
}

/// Formats a meeting (title, brief, marks, cleaned transcript excerpt) for
/// pasting or sending to an agent.
pub fn format_meeting_for_agent(
    title: &str,
    r: &Recording,
    brief: Option<&str>,
    marks: &[MeetingMark],
    transcript: Option<&str>,
) -> String {
    let (clock, iso) = crate::time::clock_and_iso_date(r.started);
    let mut out = format!(
        "# {title}\nDate: {iso} {clock}\nFolder: `{}`\n",
        crate::paths::tilde(std::path::Path::new(&r.path))
    );
    if let Some(b) = brief.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str("\n## Brief\n\n");
        out.push_str(b);
        out.push('\n');
    }
    if !marks.is_empty() {
        out.push_str("\n## Marks\n\n");
        for (i, m) in marks.iter().enumerate() {
            let kind_tag = m
                .kind
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty() && *k != "mark")
                .map(|k| format!(" [{k}]"))
                .unwrap_or_default();
            match m.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(n) => out.push_str(&format!(
                    "- **{}** (Mark {}){kind_tag}: {n}\n",
                    crate::time::clock_hms(m.at),
                    i + 1
                )),
                None => out.push_str(&format!(
                    "- **{}** (Mark {}){kind_tag}\n",
                    crate::time::clock_hms(m.at),
                    i + 1
                )),
            }
        }
    }
    if let Some(tx) = transcript {
        let excerpt = clean_transcript_excerpt(tx, 120, 6000);
        if !excerpt.is_empty() {
            out.push_str("\n## Transcript\n\n");
            out.push_str(&excerpt);
            out.push('\n');
        }
    }
    out
}

/// Lines of a transcript that hold every word: (line number, the line).
pub fn transcript_hits(text: &str, words: &[String], limit: usize) -> Vec<(usize, String)> {
    if words.is_empty() || limit == 0 {
        return vec![];
    }
    let mut out = vec![];
    for (i, line) in text.lines().enumerate() {
        if is_voxtype_preamble(line) {
            continue;
        }
        if words
            .iter()
            .all(|w| crate::docs::contains_lower(line, w.as_str()))
        {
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

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct VpnProfile {
    pub name: String,
    pub default: bool,
    pub phase: String,
}

/// Where a VPN profile stands, as the row needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vpn {
    Off,
    /// On its way up, or trying to get back.
    Connecting,
    Up,
}

impl VpnProfile {
    pub fn vpn(&self) -> Vpn {
        match self.phase.as_str() {
            "held" | "stale" | "up" | "connected" => Vpn::Up,
            "starting" | "signin" | "reconnecting" => Vpn::Connecting,
            _ => Vpn::Off,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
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
            r#"{"id":"kepler-deploy","label":"kepler452b deploy","phase":"failed","last":{"outcome":"failed","at":0},"error":"wrangler exited 1"}"#,
        )
        .unwrap();
        assert!(t.failed());
        // Acknowledged on Switchyard, it is no longer red here.
        let acked = YardTask {
            phase: "idle".into(),
            ..t.clone()
        };
        assert!(!acked.failed());
        let gone = YardTask {
            unreachable: Some(1.0),
            ..t.clone()
        };
        assert_eq!((gone.failed(), gone.tone()), (false, Tone::Dim));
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
    fn only_a_meeting_with_a_link_is_joined() {
        let days: Vec<Day> = serde_json::from_str(
            r#"[{"events":[
            {"uid":"lunch","title":"Lunch","start":1100,"end":1200},
            {"uid":"sync","title":"Sync","start":1300,"end":1400,"link":"https://meet"}]}]"#,
        )
        .unwrap();
        assert_eq!(next_event(&days, 1000.0).unwrap().title, "Lunch");
        assert_eq!(next_event(&days, 1000.0).unwrap().join_key(), None);
        let j = next_join(&days, 1000.0).unwrap();
        assert_eq!(j.join_key().as_deref(), Some("sync@1300"));
    }

    #[test]
    fn the_active_player_is_the_one_the_key_pauses() {
        let t: Tannoy = serde_json::from_str(
            r#"{"active":"mpris.b","players":[
            {"key":"a","bus":"mpris.a","status":"playing","track":{"title":"A"}},
            {"key":"b","bus":"mpris.b","status":"paused","track":{"title":"B"}}]}"#,
        )
        .unwrap();
        assert_eq!(t.player().unwrap().key, "b");
    }

    #[test]
    fn notif_queries() {
        let q = NotifQuery::parse("discord 2h build");
        assert_eq!(q.since.as_deref(), Some("2h"));
        let n = Notif {
            app: "Discord".into(),
            summary: "Spammy".into(),
            body: "build 412 is up".into(),
            ..Notif::default()
        };
        assert!(q.matches(&n));
        assert!(!NotifQuery::parse("slack").matches(&n));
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
    fn transcript_lines_and_clean() {
        let raw = "Loading audio file: \"/x.wav\"\nAudio format: 16000 Hz\nProcessing 100 samples (0.01s)...\n# Intro\nwe ship the build friday\nnothing\n- Build review";
        let hits = transcript_hits(raw, &["build".into()], 5);
        assert_eq!(
            hits,
            vec![
                (5, "we ship the build friday".into()),
                (7, "Build review".into())
            ]
        );
        let cleaned = clean_transcript(raw);
        assert!(!cleaned.contains("Loading audio file:"));
        assert!(cleaned.contains("we ship the build friday"));
    }

    #[test]
    fn logbook_title_resolution_and_agent_format() {
        let r = Recording {
            kind: "meeting".into(),
            path: "/h/Audio/meetings/2026-12-11_10-04-28".into(),
            started: 250.0,
            length: 2700.0,
            marks: 1,
            ..Default::default()
        };
        let days: Vec<Day> = serde_json::from_str(
            r#"[{"date":"d","events":[{"title":"Signet Review","start":200,"end":400}]}]"#,
        )
        .unwrap();
        assert_eq!(resolve_meeting_title(&r, &days), "Signet Review");
        let agent = format_meeting_for_agent(
            "Signet Review",
            &r,
            Some("TL;DR: ship it"),
            &[MeetingMark {
                id: Some("m1".into()),
                at: 95.0,
                kind: Some("decision".into()),
                note: Some("check KMS".into()),
            }],
            Some("Loading audio file: \"x\"\nLet us ship."),
        );
        assert!(agent.contains("TL;DR: ship it"));
        assert!(agent.contains("(Mark 1) [decision]: check KMS"));
        assert!(!agent.contains("Loading audio file:"));
    }

    #[test]
    fn logbook_reads_v062_and_v070_live_meetings_and_marks() {
        let old: LiveMeeting = serde_json::from_str(
            r#"{"dir":"/m","started":1.0,"chunk":1,"chunk_path":"/m/c.wav","marks":[12.5,30.0],"source":"mic"}"#,
        )
        .unwrap();
        assert_eq!(old.mark_entries().len(), 2);
        assert_eq!(old.mark_entries()[0].at, 12.5);
        assert_eq!(old.mark_entries()[0].note, None);

        let hybrid: LiveMeeting = serde_json::from_str(
            r#"{"dir":"/m","started":1.0,"chunk":1,"chunk_path":"/m/c.wav","marks":[12.5],"mark_notes":["Keep fallback"],"source":"mic"}"#,
        )
        .unwrap();
        assert_eq!(
            hybrid.mark_entries()[0].note.as_deref(),
            Some("Keep fallback")
        );

        let rich: LiveMeeting = serde_json::from_str(
            r#"{"dir":"/m","started":1.0,"chunk":1,"chunk_path":"/m/c.wav","marks":[{"id":"m1","at":12.5,"kind":"decision","note":"Keep fallback"}],"source":"mic","calendar_summary":"10:00-10:45 · 4 people"}"#,
        )
        .unwrap();
        let entries = rich.mark_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id.as_deref(), Some("m1"));
        assert_eq!(entries[0].kind.as_deref(), Some("decision"));
        assert_eq!(entries[0].note.as_deref(), Some("Keep fallback"));
        assert_eq!(
            rich.calendar_summary.as_deref(),
            Some("10:00-10:45 · 4 people")
        );

        let status: LogbookStatus = serde_json::from_str(
            r#"{
                "recordings":[{"kind":"meeting","path":"/m","started":1.0,"length":60.0,"chunks":1,"marks":2,"noted_marks":1,"transcript":"ready","brief":"ready","followups":3,"sync_note_target":"~/Sites/notes/sync.md","bytes":100}],
                "brief_jobs":[{"dir":"/m","state":"running","kind":"brief"}]
            }"#,
        )
        .unwrap();
        assert_eq!(status.recordings[0].noted_marks, 1);
        assert_eq!(status.recordings[0].brief, "ready");
        assert_eq!(status.recordings[0].followups, 3);
        assert_eq!(
            status.recordings[0].sync_note_target.as_deref(),
            Some("~/Sites/notes/sync.md")
        );
        assert_eq!(status.job_for("/m").unwrap().kind, "brief");

        let dir = std::env::temp_dir().join(format!("concourse-marks-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("marks.json"), r#"[{"at":42.5},{"at":10.0}]"#).unwrap();
        let m_old = read_meeting_marks(&dir);
        assert_eq!(m_old.len(), 2);
        assert_eq!(m_old[0].at, 10.0);
        assert_eq!(m_old[1].at, 42.5);

        std::fs::write(
            dir.join("marks.json"),
            r#"[{"id":"m2","at":30.0,"kind":"action","note":"Send recap"},{"id":"m1","at":5.0,"kind":"decision","note":"Ship"}]"#,
        )
        .unwrap();
        let m_rich = read_meeting_marks(&dir);
        assert_eq!(m_rich.len(), 2);
        assert_eq!(m_rich[0].id.as_deref(), Some("m1"));
        assert_eq!(m_rich[0].kind.as_deref(), Some("decision"));
        assert_eq!(m_rich[1].note.as_deref(), Some("Send recap"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
