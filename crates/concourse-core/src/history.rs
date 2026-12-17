//! What you picked and when, so the box can rank by habit: a pick counts
//! less as it ages (half after two weeks), and more when it was at this time
//! of day.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// Picks kept per row.
const KEEP: usize = 40;
const HALF_LIFE_DAYS: f64 = 14.0;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct History {
    /// Row id to the times it was picked, oldest first.
    pub picks: BTreeMap<String, Vec<f64>>,
}

impl History {
    pub fn load(path: &Path) -> History {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec(self)?)?;
        std::fs::rename(tmp, path)
    }

    pub fn pick(&mut self, id: &str, at: f64) {
        let v = self.picks.entry(id.to_string()).or_default();
        v.push(at);
        if v.len() > KEEP {
            let drop = v.len() - KEEP;
            v.drain(..drop);
        }
    }

    /// Records a pick in the file at `path`, read fresh so two boxes (or a
    /// box and `concourse` itself) don't drop each other's picks.
    pub fn record(path: &Path, id: &str, at: f64) -> std::io::Result<()> {
        let mut h = History::load(path);
        h.pick(id, at);
        h.save(path)
    }

    /// How much history lifts a row now: about 1 per recent pick, up to
    /// half again for picks at this hour.
    pub fn score(&self, id: &str, now: f64, hour_now: u32, hour_of: impl Fn(f64) -> u32) -> f64 {
        let Some(v) = self.picks.get(id) else {
            return 0.0;
        };
        v.iter()
            .map(|&t| {
                let age = ((now - t) / 86400.0).max(0.0);
                let decay = 0.5f64.powf(age / HALF_LIFE_DAYS);
                let h = hour_of(t);
                let d = (h as i32 - hour_now as i32).rem_euclid(24);
                let near = d <= 1 || d >= 23;
                decay * if near { 1.5 } else { 1.0 }
            })
            .sum()
    }

    pub fn count(&self, id: &str) -> usize {
        self.picks.get(id).map_or(0, |v| v.len())
    }

    pub fn forget(&mut self, id: &str) {
        self.picks.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_and_same_hour_count_more() {
        let mut h = History::default();
        let day = 86400.0;
        let now = 100.0 * day;
        h.pick("old", now - 28.0 * day);
        h.pick("new", now - 60.0);
        let hour = |t: f64| ((t / 3600.0) as u32) % 24;
        let old = h.score("old", now, hour(now), hour);
        let new = h.score("new", now, hour(now), hour);
        assert!(new > 1.4 && old < 0.4, "{new} {old}");
        assert_eq!(h.score("none", now, 0, hour), 0.0);
    }

    #[test]
    fn keeps_the_last_picks() {
        let mut h = History::default();
        for i in 0..100 {
            h.pick("a", i as f64);
        }
        assert_eq!(h.count("a"), KEEP);
        assert_eq!(h.picks["a"][0], 60.0);
    }
}
