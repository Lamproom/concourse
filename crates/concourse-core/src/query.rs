//! What the typed text asks for. In the mixed box a leading character picks
//! a source; a box opened on one source (`concourse clip`) takes the text as
//! it is.

use serde::{Deserialize, Serialize};

/// What the box searches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Apps, binds, tasks, repos, lamps, power, calc and the web, together.
    #[default]
    All,
    /// Every app, A to Z.
    Apps,
    Files,
    Clip,
    Windows,
    Symbols,
    Power,
    /// Switchyard's tasks, as tiles.
    Yard,
    /// Markdown notes in `~/Sites/notes`.
    Notes,
    /// Quick-capture and append into `~/Sites/notes`.
    Capture,
    /// Telegraph's notification history.
    Notifs,
    /// Logbook's meetings, captures, marks, briefs and transcripts.
    Transcripts,
    /// Cross-agent transcript search (Claude, Antigravity, T3, notes, Logbook).
    Memory,
    /// Drop a mark with a short aside into the live Logbook meeting.
    MarkNote,
    /// A new Waybill task.
    Add,
    Calc,
    /// A shell line.
    Run,
    /// Lines from stdin (`--dmenu`).
    Dmenu,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::All => "all",
            Mode::Apps => "apps",
            Mode::Files => "files",
            Mode::Clip => "clipboard",
            Mode::Windows => "windows",
            Mode::Symbols => "symbols",
            Mode::Power => "power",
            Mode::Yard => "yard",
            Mode::Notes => "notes",
            Mode::Capture => "capture",
            Mode::Notifs => "telegraph",
            Mode::Transcripts => "logbook",
            Mode::Memory => "memory",
            Mode::MarkNote => "mark",
            Mode::Add => "waybill",
            Mode::Calc => "calc",
            Mode::Run => "run",
            Mode::Dmenu => "dmenu",
        }
    }

    /// The mode a command-line word names: `concourse files`.
    pub fn from_word(w: &str) -> Option<Mode> {
        Some(match w {
            "all" => Mode::All,
            "apps" => Mode::Apps,
            "files" | "file" => Mode::Files,
            "clip" | "clipboard" => Mode::Clip,
            "windows" | "window" | "alt-tab" => Mode::Windows,
            "symbols" | "emoji" => Mode::Symbols,
            "power" => Mode::Power,
            "yard" | "switchyard" => Mode::Yard,
            "notes" | "note" | "docs" => Mode::Notes,
            "capture" | "quick-note" => Mode::Capture,
            "telegraph" | "notifications" | "notifs" => Mode::Notifs,
            "transcripts" | "logbook" | "meetings" => Mode::Transcripts,
            "memory" | "mem" | "recall" | "sessions" | "waypost" => Mode::Memory,
            "mark" => Mode::MarkNote,
            "add" | "task" => Mode::Add,
            "calc" => Mode::Calc,
            "run" => Mode::Run,
            _ => return None,
        })
    }

    pub fn placeholder(self) -> &'static str {
        match self {
            Mode::All => "Apps, tasks, binds, ; notes, ? logbook, ++ capture, / files",
            Mode::Apps => "Apps",
            Mode::Files => "Files and folders",
            Mode::Clip => "Clipboard history",
            Mode::Windows => "Windows",
            Mode::Symbols => "Symbols and emoji",
            Mode::Power => "Lock, screens off, suspend, reboot",
            Mode::Yard => "Switchyard tasks: a name, a tag, a repo",
            Mode::Notes => "Search titles, headings, tags and text in notes (;+ captures)",
            Mode::Capture => "Note text, @note#heading text, or /folder/slug text",
            Mode::Notifs => "Notifications: an app, a span such as 2h, words",
            Mode::Transcripts => "Browse meetings, titles, marks, or words · ?+ adds a mark note",
            Mode::Memory => {
                "Search Claude, Antigravity, T3, notes & Logbook · project:name from:claude"
            }
            Mode::MarkNote => "Short aside to attach to a live Logbook mark",
            Mode::Add => "A new Waybill task: title, project:name, +tag",
            Mode::Calc => "A sum, or a conversion: 5 mi to km",
            Mode::Run => "A shell line",
            Mode::Dmenu => "",
        }
    }
}

/// The screens Tab goes through, from the mixed box and back to it. Power is
/// next to the mixed box, so Super+D, Tab opens it; Switchyard is last, so
/// Shift+Tab opens it.
pub const SCREENS: &[Mode] = &[
    Mode::All,
    Mode::Power,
    Mode::Clip,
    Mode::Files,
    Mode::Notes,
    Mode::Transcripts,
    Mode::Memory,
    Mode::Windows,
    Mode::Symbols,
    Mode::Yard,
];

impl Mode {
    /// The screen Tab (or with `back`, Shift+Tab) goes to from this one. A
    /// mode that is not among them leads to the mixed box.
    pub fn neighbor(self, back: bool) -> Mode {
        let n = SCREENS.len();
        match SCREENS.iter().position(|m| *m == self) {
            Some(i) => SCREENS[(i + if back { n - 1 } else { 1 }) % n],
            None => Mode::All,
        }
    }
}

/// The prefixes the mixed box reads, longest first so `++` beats `+`.
pub const PREFIXES: &[(&str, Mode)] = &[
    ("++", Mode::Capture),
    (";+", Mode::Capture),
    ("?+", Mode::MarkNote),
    ("??", Mode::Memory),
    (":", Mode::Clip),
    ("/", Mode::Files),
    (";", Mode::Notes),
    ("?", Mode::Transcripts),
    (".", Mode::Symbols),
    ("$", Mode::Windows),
    ("!", Mode::Notifs),
    ("+", Mode::Add),
    ("=", Mode::Calc),
    (">", Mode::Run),
    ("#", Mode::Yard),
];

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Query {
    pub mode: Mode,
    /// The words to match, without the prefix and the `@` time.
    pub text: String,
    /// `@18:00`, `@fri 17:30`: when to run a Switchyard task.
    pub at: Option<String>,
}

/// Reads `input` typed into a box opened on `base`.
pub fn parse(input: &str, base: Mode) -> Query {
    let mut mode = base;
    let mut text = input.trim_start();
    if base == Mode::All {
        let hit = match text.as_bytes().first().copied() {
            Some(b'+') if text.starts_with("++") => Some((2, Mode::Capture)),
            Some(b'+') => Some((1, Mode::Add)),
            Some(b';') if text.starts_with(";+") => Some((2, Mode::Capture)),
            Some(b';') => Some((1, Mode::Notes)),
            Some(b'?') if text.starts_with("?+") => Some((2, Mode::MarkNote)),
            Some(b'?') if text.starts_with("??") => Some((2, Mode::Memory)),
            Some(b'?') => Some((1, Mode::Transcripts)),
            Some(b':') => Some((1, Mode::Clip)),
            Some(b'/') => Some((1, Mode::Files)),
            Some(b'.') => Some((1, Mode::Symbols)),
            Some(b'$') => Some((1, Mode::Windows)),
            Some(b'!') => Some((1, Mode::Notifs)),
            Some(b'=') => Some((1, Mode::Calc)),
            Some(b'>') => Some((1, Mode::Run)),
            Some(b'#') => Some((1, Mode::Yard)),
            _ => None,
        };
        if let Some((len, m)) = hit {
            mode = m;
            text = text[len..].trim_start();
        }
    } else if base == Mode::Notes
        && let Some(rest) = text.strip_prefix('+')
    {
        mode = Mode::Capture;
        text = rest.trim_start();
    } else if base == Mode::Transcripts
        && let Some(rest) = text.strip_prefix('+')
    {
        mode = Mode::MarkNote;
        text = rest.trim_start();
    }
    let mut at = None;
    if mode == Mode::All
        && let Some(i) = text
            .rfind(" @")
            .or_else(|| text.starts_with('@').then_some(0))
    {
        let when = text[i..].trim_start().trim_start_matches('@').trim();
        if when.is_empty() {
            text = &text[..i];
        } else if like_a_time(when) {
            at = Some(when.to_string());
            text = &text[..i];
        }
    }
    Query {
        mode,
        text: text.trim().to_string(),
        at,
    }
}

/// Whether the words after an `@` are a time Switchyard could read, or the
/// start of one: `18:00`, `fri 17:30`, `tom`, `in 30m`. Anything else, such
/// as `@home`, is part of the search. Switchyard knows a day by its first
/// three letters.
fn like_a_time(when: &str) -> bool {
    const WORDS: [&str; 10] = [
        "in",
        "today",
        "tomorrow",
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ];
    let digit = |s: &str| s.starts_with(|c: char| c.is_ascii_digit());
    if digit(when.strip_prefix('+').unwrap_or(when).trim_start()) {
        return true;
    }
    let mut words = when.split_whitespace();
    let first = words.next().unwrap_or_default().to_lowercase();
    let starts = WORDS.iter().any(|w| w.starts_with(&first));
    match words.next() {
        None => starts,
        Some(time) => {
            digit(time) && (starts || WORDS[3..].iter().any(|d| first.starts_with(&d[..3])))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_pick_a_source() {
        let q = parse(":itch", Mode::All);
        assert_eq!((q.mode, q.text.as_str()), (Mode::Clip, "itch"));
        let q = parse("!discord 2h", Mode::All);
        assert_eq!((q.mode, q.text.as_str()), (Mode::Notifs, "discord 2h"));
        let q = parse("+ trim elephant", Mode::All);
        assert_eq!((q.mode, q.text.as_str()), (Mode::Add, "trim elephant"));
        let q = parse("++ @signet#KMS check", Mode::All);
        assert_eq!(
            (q.mode, q.text.as_str()),
            (Mode::Capture, "@signet#KMS check")
        );
        let q = parse(";+ check", Mode::All);
        assert_eq!((q.mode, q.text.as_str()), (Mode::Capture, "check"));
        let q = parse("; signet", Mode::All);
        assert_eq!((q.mode, q.text.as_str()), (Mode::Notes, "signet"));
        let q = parse("+ note", Mode::Notes);
        assert_eq!((q.mode, q.text.as_str()), (Mode::Capture, "note"));
        let q = parse("?+ ask samira", Mode::All);
        assert_eq!((q.mode, q.text.as_str()), (Mode::MarkNote, "ask samira"));
        let q = parse("+ ask samira", Mode::Transcripts);
        assert_eq!((q.mode, q.text.as_str()), (Mode::MarkNote, "ask samira"));
        let q = parse("#deploy", Mode::All);
        assert_eq!((q.mode, q.text.as_str()), (Mode::Yard, "deploy"));
    }

    #[test]
    fn a_fixed_mode_takes_text_as_is() {
        let q = parse(":x", Mode::Clip);
        assert_eq!((q.mode, q.text.as_str()), (Mode::Clip, ":x"));
    }

    #[test]
    fn tab_goes_round_the_screens_power_first() {
        assert_eq!(Mode::All.neighbor(false), Mode::Power);
        assert_eq!(Mode::Power.neighbor(true), Mode::All);
        assert_eq!(Mode::All.neighbor(true), Mode::Yard);
        assert_eq!(Mode::Symbols.neighbor(false), Mode::Yard);
        assert_eq!(Mode::Yard.neighbor(false), Mode::All);
        assert_eq!(Mode::Calc.neighbor(false), Mode::All);
        for m in SCREENS {
            assert_eq!(m.neighbor(false).neighbor(true), *m);
        }
    }

    #[test]
    fn at_is_a_time() {
        let q = parse("deploy @fri 17:30", Mode::All);
        assert_eq!(q.text, "deploy");
        assert_eq!(q.at.as_deref(), Some("fri 17:30"));
        let q = parse("deploy @", Mode::All);
        assert_eq!((q.text.as_str(), q.at), ("deploy", None));
        let q = parse("deploy @weds 10:00", Mode::All);
        assert_eq!(q.at.as_deref(), Some("weds 10:00"));
        let q = parse("deploy @tom", Mode::All);
        assert_eq!((q.text.as_str(), q.at.as_deref()), ("deploy", Some("tom")));
        for plain in ["me@home", "me @home", "@samira", "notes @in the box"] {
            let q = parse(plain, Mode::All);
            assert_eq!((q.text.as_str(), q.at), (plain, None));
        }
    }

    #[test]
    fn words_name_modes() {
        assert_eq!(Mode::from_word("clip"), Some(Mode::Clip));
        assert_eq!(Mode::from_word("apps"), Some(Mode::Apps));
        assert_eq!(Mode::from_word("switchyard"), Some(Mode::Yard));
        assert_eq!(Mode::from_word("nope"), None);
    }
}
