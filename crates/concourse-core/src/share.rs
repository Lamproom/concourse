//! Screen shares, from two sources that each see what the other cannot.
//!
//! PipeWire's graph and Logbook ([`Shares::live`]) say outright whether a
//! portal cast or a recording runs, a still screen included.
//!
//! The compositor also sees clients that copy the screen themselves, but
//! says less about them. Hyprland's event socket has `screencast>>1,KIND`
//! when a client starts copying the screen, `screencast>>0,KIND` when it
//! stops or copies no frame for half a second. A share of a screen that
//! stands still therefore looks stopped until something moves, so a stop is
//! only trusted after the box has opened (which moves something) and no
//! start followed.
//!
//! [`Shares`] keeps both and remembers when the screen was last copied. The
//! box asks [`Shares::verdict`] as it opens:
//!
//! - `Sharing`: hide private text.
//! - `Probe`: a share ended recently, so it may only be standing still, or
//!   PipeWire does not answer. Open with private text hidden; if no start
//!   arrives within [`PROBE_SECS`] of the box appearing, show it.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckAction {
    None,
    Schedule,
    Cancel,
}

/// Per-open privacy state matching the probe protocol: open blurred on `Probe`
/// or missing daemon, reveal once `PROBE_SECS` elapses without a `Sharing`
/// verdict, and stay revealed across subsequent unrelated `Probe` updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OpenPrivacy {
    pub hidden: bool,
    pub probed: bool,
}

impl OpenPrivacy {
    pub fn on_open(verdict: Option<Verdict>) -> (Self, CheckAction) {
        match verdict {
            Some(Verdict::Clear) => (
                Self {
                    hidden: false,
                    probed: true,
                },
                CheckAction::Cancel,
            ),
            Some(Verdict::Sharing) => (
                Self {
                    hidden: true,
                    probed: false,
                },
                CheckAction::Cancel,
            ),
            Some(Verdict::Probe) | None => (
                Self {
                    hidden: true,
                    probed: false,
                },
                CheckAction::Schedule,
            ),
        }
    }

    pub fn on_share_check(&mut self, verdict: Option<Verdict>) -> (bool, CheckAction) {
        let prev = self.hidden;
        let action = match verdict {
            Some(Verdict::Clear) | Some(Verdict::Probe) => {
                self.hidden = false;
                self.probed = true;
                CheckAction::Cancel
            }
            Some(Verdict::Sharing) => {
                self.hidden = true;
                self.probed = false;
                CheckAction::Cancel
            }
            None => {
                self.hidden = true;
                self.probed = false;
                CheckAction::Schedule
            }
        };
        (self.hidden != prev, action)
    }

    pub fn on_daemon_event(&mut self, verdict: Option<Verdict>) -> (bool, CheckAction) {
        let prev = self.hidden;
        let action = match verdict {
            Some(Verdict::Clear) => {
                self.hidden = false;
                self.probed = true;
                CheckAction::Cancel
            }
            Some(Verdict::Sharing) => {
                self.hidden = true;
                self.probed = false;
                CheckAction::Cancel
            }
            Some(Verdict::Probe) => {
                if self.probed {
                    CheckAction::None
                } else {
                    self.hidden = true;
                    CheckAction::Schedule
                }
            }
            None => {
                self.hidden = true;
                self.probed = false;
                CheckAction::Schedule
            }
        };
        (self.hidden != prev, action)
    }
}

#[derive(Debug, Default)]
pub struct Shares {
    /// The compositor's running copies, by kind.
    running: BTreeMap<String, u32>,
    /// PipeWire or Logbook says the screen is cast or recorded now.
    live: bool,
    /// PipeWire does not answer, so `live` may be missing a share.
    blind: bool,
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
        let n = match self.running.get_mut(kind) {
            Some(n) => n,
            None => self.running.entry(kind.to_string()).or_insert(0),
        };
        if state.trim() == "1" {
            *n += 1;
        } else {
            *n = n.saturating_sub(1);
            self.last_stop = Some(now);
        }
        self.last_seen = Some(now);
        true
    }

    /// Takes whether a compositor that can be asked (niri) says the screen is
    /// copied now. Saying the same again changes nothing, so it can be asked
    /// after every reconnect. Returns whether anything changed.
    pub fn set_compositor(&mut self, kind: &str, active: bool, now: f64) -> bool {
        let was = self.running.get(kind).is_some_and(|n| *n > 0);
        if was == active {
            return false;
        }
        self.running.insert(kind.to_string(), u32::from(active));
        if !active {
            self.last_stop = Some(now);
        }
        self.last_seen = Some(now);
        true
    }

    /// Takes what PipeWire and Logbook say: whether the screen is cast or
    /// recorded, and whether PipeWire answers at all. One that goes away
    /// during a share counts as a share that just ended.
    pub fn live(&mut self, active: bool, connected: bool, now: f64) {
        if self.live && !active {
            self.last_stop = Some(now);
        }
        if self.live || active {
            self.last_seen = Some(now);
        }
        self.live = active;
        self.blind = !connected;
    }

    fn running(&self) -> bool {
        self.live || self.running.values().any(|n| *n > 0)
    }

    pub fn busy(&self, now: f64) -> bool {
        self.running() || self.last_stop.is_some_and(|t| now - t < GRACE_SECS)
    }

    pub fn verdict(&self, now: f64) -> Verdict {
        if self.busy(now) {
            Verdict::Sharing
        } else if self.blind || self.last_seen.is_some_and(|t| now - t < RECENT_SECS) {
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
        if self.running() {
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

    /// Drops the compositor's copies, for one that does not report them: what
    /// an earlier one said must not stay up. This is no news of a share, so
    /// the times stand. Returns whether there was anything to drop.
    pub fn forget_compositor(&mut self) -> bool {
        let had = self.running.values().any(|n| *n > 0);
        self.running.clear();
        had
    }

    /// The compositor was not heard for a while, so what it said no longer
    /// counts: probe for the next few hours. PipeWire's word stands.
    pub fn unsure(&mut self, now: f64) {
        self.running.clear();
        self.last_stop = None;
        self.last_seen = Some(now);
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
    fn a_live_share_needs_no_probe() {
        let mut s = Shares::default();
        s.live(false, true, 0.0);
        assert_eq!(s.verdict(0.0), Verdict::Clear);
        s.live(true, true, 10.0);
        assert_eq!(s.verdict(10.0), Verdict::Sharing);
        // Hyprland calls a still screen stopped, and may restart: PipeWire
        // knows better.
        s.feed("screencast>>1,0", 11.0);
        s.feed("screencast>>0,0", 12.0);
        s.unsure(13.0);
        assert_eq!(s.verdict(1000.0), Verdict::Sharing);
        assert_eq!(s.next_transition(1000.0), None);
        s.live(false, true, 1000.0);
        assert_eq!(s.verdict(1001.0), Verdict::Sharing);
        assert_eq!(s.next_transition(1001.0), Some(1000.0 + GRACE_SECS));
        assert_eq!(s.verdict(1003.0), Verdict::Probe);
    }

    #[test]
    fn a_pipewire_that_is_gone_is_never_clear() {
        let mut s = Shares::default();
        s.live(false, false, 0.0);
        assert_eq!(s.verdict(2.0 * RECENT_SECS), Verdict::Probe);
        // Logbook still says what it knows.
        s.live(true, false, 1.0);
        assert_eq!(s.verdict(1.0), Verdict::Sharing);
        s.live(false, true, 2.0);
        assert_eq!(s.verdict(3.0 + RECENT_SECS), Verdict::Clear);
    }

    #[test]
    fn a_compositor_asked_twice_counts_once() {
        let mut s = Shares::default();
        assert!(!s.set_compositor("niri", false, 0.0));
        assert_eq!(s.verdict(0.0), Verdict::Clear);
        assert_eq!(s.last_seen(), None);
        // Asked again after each reconnect while one cast runs.
        assert!(s.set_compositor("niri", true, 10.0));
        assert!(!s.set_compositor("niri", true, 20.0));
        assert!(!s.set_compositor("niri", true, 30.0));
        assert_eq!(s.verdict(1000.0), Verdict::Sharing);
        assert_eq!(s.next_transition(1000.0), None);
        // One stop ends it, and only the first counts as the stop.
        assert!(s.set_compositor("niri", false, 1000.0));
        assert!(!s.set_compositor("niri", false, 1010.0));
        assert_eq!(s.verdict(1001.0), Verdict::Sharing);
        assert_eq!(s.next_transition(1001.0), Some(1000.0 + GRACE_SECS));
        assert_eq!(s.verdict(1003.0), Verdict::Probe);
        assert_eq!(s.verdict(1000.0 + RECENT_SECS), Verdict::Clear);
        // Dropped with the compositor, it starts over.
        assert!(s.set_compositor("niri", true, 20_000.0));
        assert!(s.forget_compositor());
        assert!(!s.set_compositor("niri", false, 20_001.0));
        assert!(!s.busy(20_001.0));
    }

    /// Sway reports no copies, and the daemon asks it again and again.
    #[test]
    fn a_compositor_that_reports_nothing_is_no_reason_to_probe() {
        let mut s = Shares::default();
        s.live(false, true, 0.0);
        assert!(!s.forget_compositor());
        assert_eq!(s.verdict(0.0), Verdict::Clear);
        assert_eq!(s.last_seen(), None);
        // The grace after a share that PipeWire saw is kept too.
        s.live(true, true, 10.0);
        s.live(false, true, 20.0);
        assert!(!s.forget_compositor());
        assert_eq!(s.verdict(21.0), Verdict::Sharing);
        assert_eq!(s.last_seen(), Some(20.0));
        // A copy the last compositor never ended does not outlive it.
        s.feed("screencast>>1,0", 30.0);
        assert!(s.forget_compositor());
        assert_eq!(s.verdict(31.0), Verdict::Probe);
        assert_eq!(s.verdict(31.0 + RECENT_SECS), Verdict::Clear);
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

    #[test]
    fn open_privacy_reveals_after_probe_and_fails_closed_on_disconnect() {
        // Open under Probe -> hidden + Schedule; ShareCheck(Probe) reveals and
        // marks probed so unrelated Probe events stay revealed until Sharing.
        let (mut p, act) = OpenPrivacy::on_open(Some(Verdict::Probe));
        assert!(p.hidden && !p.probed);
        assert_eq!(act, CheckAction::Schedule);

        let (changed, act) = p.on_share_check(Some(Verdict::Probe));
        assert!(changed && !p.hidden && p.probed);
        assert_eq!(act, CheckAction::Cancel);

        let (changed, act) = p.on_daemon_event(Some(Verdict::Probe));
        assert!(!changed && !p.hidden && p.probed);
        assert_eq!(act, CheckAction::None);

        let (changed, act) = p.on_daemon_event(Some(Verdict::Sharing));
        assert!(changed && p.hidden && !p.probed);
        assert_eq!(act, CheckAction::Cancel);

        let (changed, act) = p.on_daemon_event(Some(Verdict::Probe));
        assert!(!changed && p.hidden && !p.probed);
        assert_eq!(act, CheckAction::Schedule);

        let (changed, act) = p.on_share_check(Some(Verdict::Probe));
        assert!(changed && !p.hidden && p.probed);
        assert_eq!(act, CheckAction::Cancel);

        // Open with daemon unreachable -> stays hidden and retries on None,
        // reveals on Clear, and fails closed again on disconnect.
        let (mut p, act) = OpenPrivacy::on_open(None);
        assert!(p.hidden && !p.probed);
        assert_eq!(act, CheckAction::Schedule);

        let (changed, act) = p.on_share_check(None);
        assert!(!changed && p.hidden && !p.probed);
        assert_eq!(act, CheckAction::Schedule);

        let (changed, act) = p.on_daemon_event(Some(Verdict::Clear));
        assert!(changed && !p.hidden && p.probed);
        assert_eq!(act, CheckAction::Cancel);

        let (changed, act) = p.on_daemon_event(None);
        assert!(changed && p.hidden && !p.probed);
        assert_eq!(act, CheckAction::Schedule);
    }
}
