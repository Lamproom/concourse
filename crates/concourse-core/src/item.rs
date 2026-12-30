//! A row in the box: what it says, where it came from, and what its keys do.

use crate::art::Art;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::path::PathBuf;

/// Where a row came from. The tag at a row's right says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    App,
    Bind,
    Task,
    Card,
    Repo,
    File,
    Clip,
    Window,
    Symbol,
    Power,
    Calc,
    Web,
    Run,
    Notif,
    Doc,
    Capture,
    Transcript,
    Memory,
    Event,
    Verb,
    Line,
}

impl Source {
    /// The word at the row's right.
    pub fn tag(self) -> &'static str {
        match self {
            Source::App => "app",
            Source::Bind => "bind",
            Source::Task => "yard",
            Source::Card => "task",
            Source::Repo => "repo",
            Source::File => "file",
            Source::Clip => "clip",
            Source::Window => "window",
            Source::Symbol => "symbol",
            Source::Power => "power",
            Source::Calc => "calc",
            Source::Web => "web",
            Source::Run => "run",
            Source::Notif => "telegraph",
            Source::Doc => "note",
            Source::Capture => "capture",
            Source::Transcript => "logbook",
            Source::Memory => "memory",
            Source::Event => "timetable",
            Source::Verb => "lamp",
            Source::Line => "",
        }
    }

    /// How much a match from this source counts against others in the
    /// mixed box: apps and binds first, a web search last.
    pub fn weight(self) -> f64 {
        match self {
            Source::App => 1.0,
            Source::Bind => 0.9,
            Source::Repo => 0.9,
            Source::Task | Source::Doc => 0.85,
            Source::Capture => 0.9,
            Source::Power | Source::Verb | Source::Event | Source::Memory => 0.85,
            Source::Card => 0.7,
            Source::Window => 0.8,
            Source::Calc => 1.2,
            Source::Web => 0.0,
            _ => 1.0,
        }
    }

    /// Accent color for source pills in the mixed search list.
    pub fn pill_tone(self) -> Tone {
        match self {
            Source::Repo | Source::Calc | Source::Capture => Tone::Go,
            Source::Task | Source::Card => Tone::Caution,
            Source::Bind | Source::Verb | Source::Web | Source::Notif | Source::Doc => Tone::Frost,
            Source::App | Source::Event | Source::Memory => Tone::Violet,
            Source::Power => Tone::Burn,
            Source::Transcript => Tone::Stop,
            _ => Tone::Dim,
        }
    }
}

/// A signal color, the brand's palette by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    Frost,
    Go,
    Caution,
    Burn,
    Stop,
    Violet,
    Dim,
    Fg,
}

impl Tone {
    pub fn class(self) -> &'static str {
        match self {
            Tone::Frost => "frost",
            Tone::Go => "go",
            Tone::Caution => "caution",
            Tone::Burn => "burn",
            Tone::Stop => "stop",
            Tone::Violet => "violet",
            Tone::Dim => "dim",
            Tone::Fg => "fg",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Icon {
    /// Lazily computed initials of the row's title.
    Auto,
    /// An icon theme name (an app's, a window's class).
    Named(String),
    /// A short text tile: initials or a glyph.
    Text(Cow<'static, str>, Tone),
    /// One of Concourse's own drawings.
    Drawn(Art, Tone),
    /// An image file (a clipboard picture).
    Image(PathBuf),
    /// A solid color swatch (RGB).
    Swatch(u8, u8, u8),
}

/// The key that runs an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Enter,
    CtrlEnter,
    ShiftEnter,
    /// Ctrl and a letter.
    Ctrl(char),
}

impl Key {
    pub fn label(self) -> Cow<'static, str> {
        match self {
            Key::Enter => Cow::Borrowed("⏎"),
            Key::CtrlEnter => Cow::Borrowed("Ctrl ⏎"),
            Key::ShiftEnter => Cow::Borrowed("Shift ⏎"),
            Key::Ctrl(c) => Cow::Owned(format!("Ctrl {}", c.to_ascii_uppercase())),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeetingCopy {
    pub recording: crate::lamps::Recording,
    pub title: String,
    pub transcript_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CaptureNote {
    pub target: PathBuf,
    pub heading: Option<String>,
    pub formatted_line: String,
    pub create: bool,
    pub open_after: bool,
    pub copy_after: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SaveMeetingNote {
    pub recording_path: PathBuf,
    pub title: String,
    pub started: f64,
    pub brief_path: Option<PathBuf>,
    pub transcript_path: Option<PathBuf>,
    pub marks: Vec<crate::lamps::MeetingMark>,
}

/// The ways out of the session, by `lamproom-session`'s names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    Suspend,
    Logout,
    Reboot,
    Poweroff,
}

impl Leave {
    pub fn name(self) -> &'static str {
        match self {
            Leave::Suspend => "suspend",
            Leave::Logout => "logout",
            Leave::Reboot => "reboot",
            Leave::Poweroff => "poweroff",
        }
    }
}

/// What a row does.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Run a program, detached from the box (a lamp's CLI, xdg-open).
    Spawn {
        argv: Vec<String>,
        dir: Option<PathBuf>,
    },
    /// Run a program and wait for it: the box closes when it succeeds and
    /// shows what it said when it fails (`waybill add`, `yard run`).
    Run {
        argv: Vec<String>,
        dir: Option<PathBuf>,
    },
    /// Start an app in its own systemd scope, so it outlives the box and
    /// the OOM killer sees it alone. `terminal` wraps it in the terminal.
    Launch {
        argv: Vec<String>,
        terminal: bool,
        name: String,
        dir: Option<PathBuf>,
    },
    /// Set the default application for `mime` via `lamproom defaults set`.
    SetDefaultApp {
        mime: String,
        desktop_id: String,
        app_name: String,
    },
    /// A shell line in the terminal (`>`), held open after it ends; an
    /// empty line opens a shell there.
    Terminal { line: String, dir: Option<PathBuf> },
    /// A Hyprland dispatch: a Lua expression for 0.55's Lua config.
    Dispatch(String),
    /// Suspend, or end the session: `shown` is what the box said would be
    /// cut off, so anything newer is said before it happens.
    Leave { how: Leave, shown: Vec<String> },
    /// Put text on the clipboard, then paste it into the window the box
    /// opened over when `paste` is set.
    Copy { text: String, paste: bool },
    /// A clipboard history entry back onto the clipboard.
    Clip { hash: String, paste: bool },
    /// Pin or unpin a clipboard entry.
    ClipPin(String),
    /// Forget a clipboard entry.
    ClipForget(String),
    /// Focus a window by address.
    Focus(String),
    /// Close a window by address, without focusing it.
    CloseWindow(String),
    /// Move a window to the current workspace and focus it.
    Bring(String),
    /// Answer a dmenu: the line at this index.
    Pick(usize),
    /// Needs a second press within a few seconds; `warn` says why.
    Again { warn: String, then: Box<Action> },
    /// Nothing runs: the box says this.
    Say(String),
    /// Replace the query (a row that leads somewhere: `+` for a new task).
    Query(String),
    /// Switch the box to another mode (the "All apps" row).
    Mode(crate::query::Mode),
    /// Open a file in Neovide (reusing a running nvim RPC socket on `workspace`).
    OpenEditor {
        path: PathBuf,
        line: Option<usize>,
        workspace: Option<i64>,
    },
    /// Copy text and paste into the focused agent/terminal window when appropriate.
    SendAgent { text: String },
    /// Read and format a note for an agent only when activated.
    DocForAgent {
        path: PathBuf,
        line: Option<usize>,
        send: bool,
    },
    /// Read and format a Logbook meeting summary or transcript only when activated.
    MeetingCopy(Box<MeetingCopy>),
    /// Atomically append or create a note in `~/Sites/notes`.
    CaptureNote(Box<CaptureNote>),
    /// Save a Logbook meeting brief/marks summary into `~/Sites/notes/meetings/`.
    SaveMeetingNote(Box<SaveMeetingNote>),
    /// Open the spacious Tier 5 Memory window on `query`.
    OpenMemoryWindow { query: String },
    /// Load turns around `focus_seq` from `memory.sqlite` and copy (or send to agent).
    CopyMemoryContext {
        session_id: String,
        focus_seq: i64,
        send: bool,
    },
    /// Focus T3 Code (or open `cwd` / copy thread deep link).
    OpenT3Thread {
        thread_id: String,
        cwd: Option<PathBuf>,
    },
}

impl Action {
    pub fn spawn<S: AsRef<str>>(argv: &[S]) -> Action {
        Action::Spawn {
            argv: argv.iter().map(|s| s.as_ref().to_string()).collect(),
            dir: None,
        }
    }

    pub fn run<S: AsRef<str>>(argv: &[S]) -> Action {
        Action::Run {
            argv: argv.iter().map(|s| s.as_ref().to_string()).collect(),
            dir: None,
        }
    }

    /// Whether the box closes after this runs (a `Run` closes once it
    /// succeeds).
    pub fn closes(&self) -> bool {
        !matches!(
            self,
            Action::Again { .. }
                | Action::Run { .. }
                | Action::Leave { .. }
                | Action::Say(_)
                | Action::Query(_)
                | Action::Mode(_)
                | Action::ClipPin(_)
                | Action::ClipForget(_)
                | Action::CloseWindow(_)
                | Action::SetDefaultApp { .. }
        )
    }
}

/// One of a row's actions and its key.
#[derive(Debug, Clone, PartialEq)]
pub struct Act {
    pub label: Cow<'static, str>,
    pub key: Key,
    pub action: Action,
}

impl Act {
    pub fn new(label: impl Into<Cow<'static, str>>, key: Key, action: Action) -> Act {
        Act {
            label: label.into(),
            key,
            action,
        }
    }
}

/// A row.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Stable across opens: what launch history counts.
    pub id: String,
    pub source: Source,
    pub title: String,
    pub sub: String,
    pub icon: Icon,
    /// A lamp on the icon (a task's state).
    pub lamp: Option<Tone>,
    /// Keycaps shown at the right (a bind's keys).
    pub keys: Vec<String>,
    /// More words that match, besides the title.
    pub hay: String,
    pub acts: Vec<Act>,
    /// Added to the ranking score (a failing task, a recent file).
    pub boost: f64,
    /// Its text must not show while the screen is shared.
    pub private: bool,
    /// A section header to group it under, in fixed order.
    pub section: Option<Cow<'static, str>>,
    /// Compact right-aligned metadata shown in single-source modes instead of a
    /// redundant source tag (`3m`, `pinned`, `HERE`, `WS 2`).
    pub meta: String,
    pub meta_tone: Option<Tone>,
    /// What it says on a tile, where the title and sub are too long.
    pub tile: Option<Box<Tile>>,
}

/// A tile's words.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub name: String,
    pub hint: String,
    /// A small tile with more on it (a Switchyard task's), in place of the
    /// big drawing.
    pub more: Option<TileMore>,
}

/// What a small tile shows besides its name and hint.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TileMore {
    /// Top right: a schedule, "heavy", the memory a run holds.
    pub corner: String,
    pub hint_tone: Option<Tone>,
    /// Bottom right: a branch and how far it is from its remote.
    pub foot: String,
    pub foot_tone: Option<Tone>,
    /// The last runs, oldest first: height from 0 to 1, and whether it passed.
    pub runs: Vec<(f64, bool)>,
    pub progress: Option<Progress>,
    /// The border's tone.
    pub edge: Option<Tone>,
}

/// The line along a small tile's bottom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Progress {
    /// How far through, 0 to 1.
    Part(f64),
    /// Waiting its turn.
    Waiting,
}

impl Item {
    pub fn new(id: impl Into<String>, source: Source, title: impl Into<String>) -> Item {
        Item {
            id: id.into(),
            source,
            title: title.into(),
            sub: String::new(),
            icon: Icon::Auto,
            lamp: None,
            keys: vec![],
            hay: String::new(),
            acts: vec![],
            boost: 0.0,
            private: false,
            section: None,
            meta: String::new(),
            meta_tone: None,
            tile: None,
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn sub(mut self, s: impl Into<String>) -> Item {
        self.sub = s.into();
        self
    }

    pub fn icon(mut self, i: Icon) -> Item {
        self.icon = i;
        self
    }

    pub fn text_icon(mut self, t: impl Into<Cow<'static, str>>, tone: Tone) -> Item {
        self.icon = Icon::Text(t.into(), tone);
        self
    }

    pub fn lamp(mut self, t: Option<Tone>) -> Item {
        self.lamp = t;
        self
    }

    pub fn hay(mut self, h: impl Into<String>) -> Item {
        self.hay = h.into();
        self
    }

    pub fn act(mut self, label: impl Into<Cow<'static, str>>, key: Key, action: Action) -> Item {
        self.acts.push(Act::new(label, key, action));
        self
    }

    pub fn boost(mut self, b: f64) -> Item {
        self.boost = b;
        self
    }

    pub fn private(mut self) -> Item {
        self.private = true;
        self
    }

    pub fn section(mut self, s: impl Into<Cow<'static, str>>) -> Item {
        self.section = Some(s.into());
        self
    }

    pub fn meta(mut self, text: impl Into<String>, tone: Option<Tone>) -> Item {
        self.meta = text.into();
        self.meta_tone = tone;
        self
    }

    pub fn drawn(mut self, art: Art, tone: Tone) -> Item {
        self.icon = Icon::Drawn(art, tone);
        self
    }

    pub fn tile(mut self, name: &str, hint: &str) -> Item {
        self.tile = Some(Box::new(Tile {
            name: name.into(),
            hint: hint.into(),
            more: None,
        }));
        self
    }

    pub fn small_tile(mut self, name: &str, hint: &str, more: TileMore) -> Item {
        self.tile = Some(Box::new(Tile {
            name: name.into(),
            hint: hint.into(),
            more: Some(more),
        }));
        self
    }

    /// The action a key runs on this row.
    pub fn action_for(&self, key: Key) -> Option<&Act> {
        self.acts.iter().find(|a| a.key == key)
    }
}

/// Up to two letters for a text tile: "Chrome (work)" is "Cw", "kitty" "ki".
pub fn initials(s: &str) -> String {
    let mut words = s
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty());
    match (words.next(), words.next()) {
        (None, _) => "·".into(),
        (Some(one), None) => one.chars().take(2).collect(),
        (Some(a), Some(b)) => {
            let mut out = String::with_capacity(8);
            out.extend(a.chars().next());
            out.extend(b.chars().next());
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_of_names() {
        assert_eq!(initials("Chrome (work)"), "Cw");
        assert_eq!(initials("kitty"), "ki");
        assert_eq!(initials("T3 Code"), "TC");
        assert_eq!(initials("  "), "·");
    }

    #[test]
    fn only_some_actions_keep_the_box_open() {
        assert!(Action::Focus("0x1".into()).closes());
        assert!(!Action::Say("no".into()).closes());
        assert!(
            !Action::Again {
                warn: "w".into(),
                then: Box::new(Action::Focus("x".into()))
            }
            .closes()
        );
    }
}
