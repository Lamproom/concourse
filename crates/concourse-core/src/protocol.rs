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
    /// Rebuild the memory FTS5 index now (if it is older than `fresh` seconds).
    ReindexMemory {
        fresh: u64,
    },
    /// Put inline bytes (base64-encoded) on the Wayland clipboard.
    Copy {
        #[serde(default)]
        mime: Option<String>,
        data_b64: String,
    },
    /// Put a file's bytes on the Wayland clipboard (used for large payloads).
    CopyFile {
        #[serde(default)]
        mime: Option<String>,
        path: String,
        #[serde(default)]
        unlink: bool,
    },
    /// Send a paste key chord via the compositor's virtual keyboard protocol.
    Paste {
        #[serde(default)]
        terminal: bool,
    },
    /// Leave: the binary was replaced, or `concourse restart`.
    Quit,
}

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes bytes as standard RFC 4648 base64 with `=` padding.
pub fn encode_base64(input: &[u8]) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(B64_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn b64_val(b: u8) -> Option<u32> {
    match b {
        b'A'..=b'Z' => Some(u32::from(b - b'A')),
        b'a'..=b'z' => Some(u32::from(b - b'a' + 26)),
        b'0'..=b'9' => Some(u32::from(b - b'0' + 52)),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decodes standard RFC 4648 base64 with strict alphabet, length, and padding checks.
pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if !bytes.len().is_multiple_of(4) {
        return Err("invalid base64 length".into());
    }
    let pad = if bytes.ends_with(b"==") {
        2
    } else if bytes.ends_with(b"=") {
        1
    } else {
        0
    };
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3 - pad);
    let last_idx = bytes.len() / 4 - 1;
    for (ci, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let is_last = ci == last_idx;
        let v0 = b64_val(chunk[0]).ok_or_else(|| "invalid base64 character".to_string())?;
        let v1 = b64_val(chunk[1]).ok_or_else(|| "invalid base64 character".to_string())?;
        match (chunk[2], chunk[3]) {
            (b'=', b'=') if is_last => {
                if (v1 & 0x0f) != 0 {
                    return Err("invalid base64 padding bits".into());
                }
                let n = (v0 << 18) | (v1 << 12);
                out.push((n >> 16) as u8);
            }
            (c2, b'=') if is_last => {
                let v2 = b64_val(c2).ok_or_else(|| "invalid base64 character".to_string())?;
                if (v2 & 0x03) != 0 {
                    return Err("invalid base64 padding bits".into());
                }
                let n = (v0 << 18) | (v1 << 12) | (v2 << 6);
                out.push((n >> 16) as u8);
                out.push((n >> 8) as u8);
            }
            (c2, c3) => {
                if c2 == b'=' || c3 == b'=' {
                    return Err("unexpected base64 padding".into());
                }
                let v2 = b64_val(c2).ok_or_else(|| "invalid base64 character".to_string())?;
                let v3 = b64_val(c3).ok_or_else(|| "invalid base64 character".to_string())?;
                let n = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
                out.push((n >> 16) as u8);
                out.push((n >> 8) as u8);
                out.push(n as u8);
            }
        }
    }
    Ok(out)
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
    /// The clipboard watcher is not running.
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
    /// Why the last run of the file indexer failed.
    #[serde(default)]
    pub index_problem: Option<String>,
    /// Sessions in the memory index, when it was written, and its state.
    #[serde(default)]
    pub memory_sessions: usize,
    #[serde(default)]
    pub memory_indexed_at: Option<f64>,
    #[serde(default)]
    pub memory_indexing: bool,
    #[serde(default)]
    pub memory_problem: Option<String>,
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
        let p_def: Request = serde_json::from_str(r#"{"cmd":"paste"}"#).unwrap();
        assert_eq!(p_def, Request::Paste { terminal: false });
        let p_term: Request = serde_json::from_str(r#"{"cmd":"paste","terminal":true}"#).unwrap();
        assert_eq!(p_term, Request::Paste { terminal: true });
        assert_eq!(
            serde_json::to_string(&p_term).unwrap(),
            r#"{"cmd":"paste","terminal":true}"#
        );
        let c_plain: Request = serde_json::from_str(r#"{"cmd":"copy","data_b64":"aGk="}"#).unwrap();
        assert_eq!(
            c_plain,
            Request::Copy {
                mime: None,
                data_b64: "aGk=".into()
            }
        );
        let c_mime: Request =
            serde_json::from_str(r#"{"cmd":"copy","mime":"image/png","data_b64":"AQID"}"#).unwrap();
        assert_eq!(
            c_mime,
            Request::Copy {
                mime: Some("image/png".into()),
                data_b64: "AQID".into()
            }
        );
        let cf: Request =
            serde_json::from_str(r#"{"cmd":"copy-file","path":"/tmp/x.tmp","unlink":true}"#)
                .unwrap();
        assert_eq!(
            cf,
            Request::CopyFile {
                mime: None,
                path: "/tmp/x.tmp".into(),
                unlink: true
            }
        );
    }

    #[test]
    fn base64_round_trips_and_rejects_invalid() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(decode_base64("").unwrap(), b"");
        for sample in [
            b"a".as_slice(),
            b"ab",
            b"abc",
            b"abcd",
            b"hello world",
            &(0u8..=255u8).collect::<Vec<_>>(),
        ] {
            let enc = encode_base64(sample);
            assert_eq!(decode_base64(&enc).unwrap(), sample);
        }
        assert_eq!(encode_base64(b"hi"), "aGk=");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert!(decode_base64("abc").is_err());
        assert!(decode_base64("ab$d").is_err());
        assert!(decode_base64("ab==").is_err());
        assert!(decode_base64("AA==AAAA").is_err());
        assert!(decode_base64("a===").is_err());
        assert!(decode_base64("AB==").is_err());
        assert!(decode_base64("AAB=").is_err());
    }
}
