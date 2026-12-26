//! Screen shares, from Hyprland's event socket: `screencast>>1,KIND` when a
//! client starts copying the screen, `screencast>>0,KIND` when it stops or
//! copies no frame for half a second. A share of a screen that stands still
//! therefore looks stopped until something moves, so a stop is only trusted
//! after the box has opened (which moves something) and no start followed.
//!
//! [`Shares`] counts starts and stops and remembers when the screen was last
//! copied. The box asks [`Shares::verdict`] as it opens:
//!
//! - `Sharing`: hide private text.
//! - `Probe`: a share ended recently, so it may only be standing still.
//!   Open with private text hidden; if no start arrives within
//!   [`PROBE_SECS`] of the box appearing, show it.
//! - `Clear`: show everything.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How long after the last stop a share may still be standing still.
pub const RECENT_SECS: f64 = 4.0 * 3600.0;
/// How long the box waits, open, for a share to wake.
pub const PROBE_SECS: f64 = 1.2;
/// After a stop, still sharing for this long (a recorder that opens a
/// session per frame stops and starts all the time).
pub const GRACE_SECS: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Clear,
    Probe,
    Sharing,
}

#[derive(Debug, Default)]
pub struct Shares {
    running: BTreeMap<String, u32>,
    /// The last stop or start.
    last_seen: Option<f64>,
    last_stop: Option<f64>,
}

impl Shares {
    /// Feeds one event line. Returns true when it was a screencast event.
    pub fn feed(&mut self, line: &str, now: f64) -> bool {
        let Some(rest) = line.strip_prefix("screencast>>") else {
            return false;
        };
        let (state, kind) = rest.split_once(',').unwrap_or((rest, ""));
        let n = self.running.entry(kind.to_string()).or_insert(0);
        if state.trim() == "1" {
            *n += 1;
        } else {
            *n = n.saturating_sub(1);
            self.last_stop = Some(now);
        }
        self.last_seen = Some(now);
        true
    }

    pub fn busy(&self, now: f64) -> bool {
        self.running.values().any(|n| *n > 0)
            || self.last_stop.is_some_and(|t| now - t < GRACE_SECS)
    }

    pub fn verdict(&self, now: f64) -> Verdict {
        if self.busy(now) {
            Verdict::Sharing
        } else if self.last_seen.is_some_and(|t| now - t < RECENT_SECS) {
            Verdict::Probe
        } else {
            Verdict::Clear
        }
    }

    /// When the screen was last being copied (for `concourse status`).
    pub fn last_seen(&self) -> Option<f64> {
        self.last_seen
    }

    /// Next timestamp when `verdict(now)` can change without new events.
    pub fn next_transition(&self, now: f64) -> Option<f64> {
        if self.running.values().any(|n| *n > 0) {
            return None;
        }
        if let Some(stop) = self.last_stop {
            let grace_end = stop + GRACE_SECS;
            if now < grace_end {
                return Some(grace_end);
            }
        }
        if let Some(seen) = self.last_seen {
            let recent_end = seen + RECENT_SECS;
            if now < recent_end {
                return Some(recent_end);
            }
        }
        None
    }

    /// Takes over from a daemon that restarted without knowing what came
    /// before: probe for the next few hours.
    pub fn unsure(now: f64) -> Shares {
        Shares {
            last_seen: Some(now),
            ..Shares::default()
        }
    }
}

/// Text to blur in place of a private row's own, by the row's place in the
/// list. It says nothing about the row, its length included: blurred text
/// can be worked out again from a recording.
pub fn decoy(row: usize) -> (&'static str, &'static str) {
    const ROWS: [(&str, &str); 5] = [
        (
            "The quick brown fox jumps over",
            "From somewhere · a while ago",
        ),
        (
            "Pack my box with five dozen jugs",
            "From a window · earlier",
        ),
        (
            "Sphinx of black quartz, judge",
            "From somewhere else · today",
        ),
        (
            "How vexingly quick daft zebras jump",
            "From a window · before that",
        ),
        (
            "Bright vixens jump, dozy fowl",
            "From somewhere · some time ago",
        ),
    ];
    ROWS[row % ROWS.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdicts() {
        let mut s = Shares::default();
        assert_eq!(s.verdict(0.0), Verdict::Clear);
        assert!(s.feed("screencast>>1,0", 10.0));
        assert!(!s.feed("activewindow>>kitty,x", 10.0));
        assert_eq!(s.verdict(11.0), Verdict::Sharing);
        assert_eq!(s.next_transition(11.0), None);
        s.feed("screencast>>0,0", 20.0);
        assert_eq!(s.verdict(21.0), Verdict::Sharing);
        assert_eq!(s.next_transition(21.0), Some(20.0 + GRACE_SECS));
        assert_eq!(s.verdict(30.0), Verdict::Probe);
        assert_eq!(s.next_transition(30.0), Some(20.0 + RECENT_SECS));
        assert_eq!(s.verdict(20.0 + RECENT_SECS + 1.0), Verdict::Clear);
        assert_eq!(s.next_transition(20.0 + RECENT_SECS + 1.0), None);
    }

    #[test]
    fn two_kinds_count_apart() {
        let mut s = Shares::default();
        s.feed("screencast>>1,0", 0.0);
        s.feed("screencast>>1,1", 0.0);
        s.feed("screencast>>0,1", 1.0);
        assert!(s.busy(100.0));
        s.feed("screencast>>0,0", 100.0);
        assert!(!s.busy(103.0));
    }
}
