//! What goes over the sockets: one JSON object per line.
//!
//! The daemon (`daemon.sock`) takes a [`Request`] and answers with one
//! [`State`] line; `subscribe` keeps the connection and sends a new line on
//! every change. The box (`board.sock`) takes a [`BoardCmd`]; a dmenu waits
//! on its connection for a [`Picked`] line.

use crate::query::Mode;
use crate::share::Verdict;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Request {
    State,
    Subscribe,
    /// Pause clipboard recording for this many seconds (0: until resumed).
    Pause {
        secs: u64,
    },
    /// Pause for `secs` when recording, or resume when already paused.
    TogglePause {
        secs: u64,
    },
    Resume,
    /// Rebuild the file index now (if it is older than `fresh` seconds).
    Reindex {
        fresh: u64,
    },
    /// Leave: the binary was replaced, or `concourse restart`.
    Quit,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Recording {
    /// History records what is copied.
    #[default]
    On,
    /// Paused by you, until `paused_until`.
    Paused,
    /// Off in the config.
    Off,
    /// The watcher (wl-paste) is not running.
    Broken,
}

/// The PipeWire and Logbook half of the screen share watch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct ScreenWatch {
    /// PipeWire answers. Without it a share may go unseen.
    pub pipewire: bool,
    /// The nodes that cast the screen now.
    pub sources: Vec<String>,
    /// Logbook records the screen.
    pub logbook: bool,
    /// Why PipeWire does not answer; None until it was first heard from.
    pub error: Option<String>,
}

impl ScreenWatch {
    /// What is wrong with it, or nothing.
    pub fn problem(&self) -> Option<String> {
        (!self.pipewire).then(|| {
            let why = self.error.as_deref().unwrap_or("no answer yet");
            format!("PipeWire is not watched ({why}), so a screen share may go unseen")
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct State {
    pub version: String,
    pub recording: Recording,
    /// Seconds since 1970; 0 for "until resumed".
    pub paused_until: Option<f64>,
    pub share: Verdict,
    #[serde(default)]
    pub screen: ScreenWatch,
    /// Entries in clipboard history.
    pub clips: usize,
    /// Paths in the file index, and when it was written.
    pub files: usize,
    pub indexed_at: Option<f64>,
    pub indexing: bool,
    /// Why recording is broken, or a config error.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Dmenu {
    pub lines: Vec<String>,
    #[serde(default)]
    pub placeholder: String,
    /// Answer with the line's index instead of the line.
    #[serde(default)]
    pub index: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum BoardCmd {
    /// Open (or, open on this mode already, close).
    Toggle {
        #[serde(default)]
        mode: Mode,
        #[serde(default)]
        query: String,
        /// Opened by Alt+Tab: releasing Alt picks.
        #[serde(default)]
        alt_tab: bool,
    },
    Open {
        #[serde(default)]
        mode: Mode,
        #[serde(default)]
        query: String,
    },
    Hide,
    Dmenu(Dmenu),
    Quit,
}

/// A dmenu's answer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Picked {
    /// The line as it was sent, or None when the box closed without one.
    pub line: Option<String>,
    pub index: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_shapes() {
        let r: Request = serde_json::from_str(r#"{"cmd":"pause","secs":1800}"#).unwrap();
        assert_eq!(r, Request::Pause { secs: 1800 });
        let b: BoardCmd = serde_json::from_str(r#"{"cmd":"toggle","mode":"clip"}"#).unwrap();
        assert_eq!(
            b,
            BoardCmd::Toggle {
                mode: Mode::Clip,
                query: String::new(),
                alt_tab: false
            }
        );
        let d = serde_json::to_string(&BoardCmd::Dmenu(Dmenu {
            lines: vec!["  a".into()],
            placeholder: "P".into(),
            index: true,
        }))
        .unwrap();
        assert_eq!(
            d,
            r#"{"cmd":"dmenu","lines":["  a"],"placeholder":"P","index":true}"#
        );
        let tp: Request = serde_json::from_str(r#"{"cmd":"toggle-pause","secs":1800}"#).unwrap();
        assert_eq!(tp, Request::TogglePause { secs: 1800 });
    }
}
