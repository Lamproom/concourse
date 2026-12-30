//! `~/.config/concourse/config.toml`. Every key is optional; a file that
//! does not parse is reported and the defaults run.

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub board: Board,
    pub launch: Launch,
    pub files: Files,
    pub notes: Notes,
    pub memory: Memory,
    pub repos: Repos,
    pub clip: Clip,
    pub web: Web,
    pub lamps: Lamps,
    pub screens: Screens,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Board {
    /// The box's width in pixels.
    pub width: f64,
    /// Dim the screen behind the box while it is open. Left out, it follows
    /// the suite's setting (`lamproom look`).
    pub scrim: Option<bool>,
    /// Seconds the box stays in memory after it closes, so the next open is
    /// instant. 0 keeps it for good.
    pub linger: u64,
    /// Rows shown at most.
    pub max_rows: usize,
    /// The workspace agents put their windows on, named so in the lists.
    pub agent_workspace: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PasteBackend {
    /// Try the daemon's native zwp-virtual-keyboard-v1 chord, falling back to
    /// wtype, ydotool, or dotool if unavailable.
    #[default]
    Auto,
    /// Only the daemon's native zwp-virtual-keyboard-v1 chord.
    Builtin,
    Wtype,
    Ydotool,
    Dotool,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Launch {
    /// Start apps in a systemd user scope of their own.
    pub scope: bool,
    /// The terminal, for apps with Terminal=true, `>` lines and logs.
    pub terminal: Vec<String>,
    /// Window classes that paste with Ctrl+Shift+V.
    pub terminal_classes: Vec<String>,
    /// How paste chords are sent into the previously focused window.
    #[serde(default)]
    pub paste_backend: PasteBackend,
    /// The workspace notes open on. Left out, the one you are on.
    pub editor_workspace: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Files {
    /// Folders to index (`~` works).
    pub roots: Vec<String>,
    /// Paths to leave out: glob patterns matched below each root (matching
    /// fd --exclude semantics).
    pub exclude: Vec<String>,
    /// Rebuild the index when file search opens and it is older than this
    /// many seconds.
    pub fresh: u64,
    /// Rebuild it this often in the background, in minutes (0: never).
    pub every: u64,
    /// Skip network shares and removable drives mounted under a root. Local
    /// disks mounted there are read.
    #[serde(default = "default_true")]
    pub one_file_system: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Notes {
    /// Root folder for Markdown notes (`~` works).
    pub root: String,
    /// Folder or file names excluded from the notes scan.
    pub exclude: Vec<String>,
    /// File extensions treated as notes (lowercase, without dot).
    pub extensions: Vec<String>,
    /// Relative path inside `root` for default quick-capture.
    pub inbox: String,
    /// Hide note titles, excerpts and previews while the screen is shared.
    pub private: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Memory {
    /// Index Claude Code, Antigravity, and T3 transcripts into local FTS5 SQLite.
    pub enabled: bool,
    /// Claude Code project roots (`~` works).
    pub claude_roots: Vec<String>,
    /// Antigravity provider data root (`~` works).
    pub antigravity_root: String,
    /// T3 Code statev2 SQLite database path (`~` works).
    pub t3_db: String,
    /// Rebuild the index when Memory opens and it is older than this many seconds.
    pub fresh: u64,
    /// Rebuild it this often in the background, in minutes (0: never).
    pub every: u64,
    /// Hide memory rows and previews while the screen is shared.
    pub private: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Repos {
    /// Folders whose git repos (up to two levels down) are rows.
    pub roots: Vec<String>,
    /// The editor a repo opens in with Ctrl+Enter, run in the terminal.
    pub editor: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Clip {
    /// Record clipboard history.
    pub record: bool,
    /// Entries kept, pinned ones not counted.
    pub max_items: usize,
    /// Megabytes kept, pinned ones not counted. 0: no limit.
    pub max_mb: u64,
    /// Minutes an entry that looks like a token or key is kept.
    pub secret_minutes: u64,
    /// Enter pastes into the window the box opened over (Ctrl+Enter only
    /// copies). Off: Enter only copies.
    pub paste: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Web {
    /// `{}` is replaced by the query.
    pub search: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Lamps {
    pub switchyard: bool,
    pub waybill: bool,
    pub telegraph: bool,
    pub timetable: bool,
    pub tannoy: bool,
    pub logbook: bool,
    pub tablet: bool,
    pub layover: bool,
}

/// How the modes that have a screen of their own are drawn.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Screens {
    pub power: PowerScreen,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct PowerScreen {
    pub view: View,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum View {
    /// Rows, best match first.
    List,
    /// Tiles that keep their places.
    #[default]
    Tiles,
}

impl Default for Board {
    fn default() -> Self {
        Board {
            width: 1120.0,
            scrim: None,
            linger: 90,
            max_rows: 40,
            agent_workspace: None,
        }
    }
}

impl Default for Launch {
    fn default() -> Self {
        Launch {
            scope: true,
            terminal: vec!["kitty".into()],
            terminal_classes: [
                "kitty",
                "float-term",
                "foot",
                "Alacritty",
                "org.wezfurlong.wezterm",
                "com.mitchellh.ghostty",
            ]
            .map(String::from)
            .to_vec(),
            paste_backend: PasteBackend::Auto,
            editor_workspace: None,
        }
    }
}

impl Default for Files {
    fn default() -> Self {
        Files {
            roots: vec!["~".into()],
            exclude: [
                "go/pkg",
                "Android/Sdk",
                "Rime/backups",
                "node_modules",
                "target",
                ".godot",
                "__pycache__",
                ".venv",
                "venv",
            ]
            .map(String::from)
            .to_vec(),
            fresh: 60,
            every: 60,
            one_file_system: true,
        }
    }
}

impl Default for Notes {
    fn default() -> Self {
        Notes {
            root: "~/Sites/notes".into(),
            exclude: [
                ".git",
                ".obsidian",
                ".zk",
                ".trash",
                "picture-disc",
                "__pycache__",
                "node_modules",
                "target",
            ]
            .map(String::from)
            .to_vec(),
            extensions: vec!["md".into()],
            inbox: "inbox.md".into(),
            private: true,
        }
    }
}

impl Default for Memory {
    fn default() -> Self {
        Memory {
            enabled: true,
            claude_roots: vec![
                "~/.claude/projects".into(),
                "~/.claude-work/projects".into(),
            ],
            antigravity_root: "~/.t3/userdata/providers/antigravity".into(),
            t3_db: "~/.t3/userdata/statev2.sqlite".into(),
            fresh: 120,
            every: 15,
            private: true,
        }
    }
}

impl Default for Repos {
    fn default() -> Self {
        Repos {
            roots: vec!["~/Sites".into()],
            editor: "nvim".into(),
        }
    }
}

impl Default for Clip {
    fn default() -> Self {
        Clip {
            record: true,
            max_items: 200,
            max_mb: 512,
            secret_minutes: 10,
            paste: true,
        }
    }
}

impl Default for Web {
    fn default() -> Self {
        Web {
            search: "https://www.google.com/search?q={}".into(),
        }
    }
}

impl Default for Lamps {
    fn default() -> Self {
        Lamps {
            switchyard: true,
            waybill: true,
            telegraph: true,
            timetable: true,
            tannoy: true,
            logbook: true,
            tablet: true,
            layover: true,
        }
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    /// The defaults, for a file that does not parse. Recording stays off
    /// unless the file leaves it alone or says true: a typo is no consent.
    fn fallback(text: &str) -> Config {
        let off = |line: &str| {
            let set = line.split('#').next().unwrap_or("");
            let set = set.to_lowercase().replace([' ', '\t', '"'], "");
            let set = set.replace(':', "=");
            set.split_once("record=")
                .is_some_and(|(_, v)| !v.starts_with("true"))
        };
        let mut c = Config::default();
        c.clip.record = !text.lines().any(off);
        c
    }

    /// The config file, or the defaults and why they run.
    pub fn load() -> (Config, Option<String>) {
        let path = crate::paths::config_file();
        match std::fs::read_to_string(&path) {
            Ok(text) => match Config::parse(&text) {
                Ok(c) => (c, None),
                Err(e) => (
                    Config::fallback(&text),
                    Some(format!("{}: {e}", path.display())),
                ),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), None),
            Err(e) => (Config::default(), Some(format!("{}: {e}", path.display()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_is_default() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
    }

    #[test]
    fn a_typo_does_not_turn_recording_on() {
        let text = "[clip]\nrecord = false # not here\nmax_itms = 5\n";
        assert!(Config::parse(text).is_err());
        assert!(!Config::fallback(text).clip.record);
        assert!(!Config::fallback("[clip]\nrecord = off").clip.record);
        assert!(!Config::fallback("[clip]\nRecord: false").clip.record);
        assert!(Config::fallback("# record = false\noops").clip.record);
    }

    #[test]
    fn a_partial_table_keeps_the_rest() {
        let c = Config::parse("[clip]\nmax_items = 50\n").unwrap();
        assert_eq!(c.clip.max_items, 50);
        assert!(c.clip.paste);
        assert_eq!(c.board.linger, 90);
    }

    #[test]
    fn unknown_keys_are_errors() {
        assert!(Config::parse("[clip]\nmax = 5\n").is_err());
    }

    #[test]
    fn power_is_tiles_unless_asked() {
        assert_eq!(Config::default().screens.power.view, View::Tiles);
        let c = Config::parse("[screens.power]\nview = \"list\"\n").unwrap();
        assert_eq!(c.screens.power.view, View::List);
        assert!(Config::parse("[screens.power]\nview = \"grid\"\n").is_err());
    }

    #[test]
    fn scrim_follows_the_suite_unless_set() {
        assert_eq!(Config::default().board.scrim, None);
        let c = Config::parse("[board]\nscrim = false\n").unwrap();
        assert_eq!(c.board.scrim, Some(false));
    }

    #[test]
    fn paste_backend_parses_all_variants_and_rejects_unknown() {
        assert_eq!(Config::default().launch.paste_backend, PasteBackend::Auto);
        for (raw, expected) in [
            ("auto", PasteBackend::Auto),
            ("builtin", PasteBackend::Builtin),
            ("wtype", PasteBackend::Wtype),
            ("ydotool", PasteBackend::Ydotool),
            ("dotool", PasteBackend::Dotool),
        ] {
            let c = Config::parse(&format!("[launch]\npaste_backend = \"{raw}\"\n")).unwrap();
            assert_eq!(c.launch.paste_backend, expected);
        }
        assert!(Config::parse("[launch]\npaste_backend = \"xdotool\"\n").is_err());
    }

    #[test]
    fn the_example_parses() {
        let text = include_str!("../../../packaging/examples/config.toml");
        assert_eq!(Config::parse(text).unwrap(), Config::default());
    }
}
