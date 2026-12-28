//! What you picked and when, so the box can rank by habit: a pick counts
//! less as it ages (half after two weeks), and more when it was at this time
//! of day.

use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// Picks kept per row.
const KEEP: usize = 40;
const HALF_LIFE_DAYS: f64 = 14.0;
const HALF_LIFE_SECS: f64 = HALF_LIFE_DAYS * 86_400.0;

#[derive(Debug, Clone, Default)]
struct HistoryCache {
    valid: bool,
    base_now: f64,
    hour_now: u32,
    scores: HashMap<String, f64>,
    has_future: HashSet<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct History {
    /// Row id to the times it was picked, oldest first.
    pub picks: BTreeMap<String, Vec<f64>>,
    #[serde(skip)]
    cache: RefCell<HistoryCache>,
}

impl PartialEq for History {
    fn eq(&self, other: &Self) -> bool {
        self.picks == other.picks
    }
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
        let v = match self.picks.get_mut(id) {
            Some(v) => v,
            None => self.picks.entry(id.to_string()).or_default(),
        };
        v.push(at);
        if v.len() > KEEP {
            let drop = v.len() - KEEP;
            v.drain(..drop);
        }
        self.cache.get_mut().valid = false;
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
                let age = ((now - t) / 86_400.0).max(0.0);
                let decay = (-age / HALF_LIFE_DAYS).exp2();
                let h = hour_of(t);
                let d = (h as i32 - hour_now as i32).rem_euclid(24);
                let near = d <= 1 || d >= 23;
                decay * if near { 1.5 } else { 1.0 }
            })
            .sum()
    }

    /// Like [`score`] using local wall-clock hours, backed by an exact
    /// exponentially-scaled per-hour cache.
    pub fn score_local(&self, id: &str, now: f64) -> f64 {
        let hour_now = crate::time::hour(now);
        self.score_local_at(id, now, hour_now)
    }

    /// Like [`score_local`] when the caller already knows `hour_now = time::hour(now)`.
    pub fn score_local_at(&self, id: &str, now: f64, hour_now: u32) -> f64 {
        let mut cache = self.cache.borrow_mut();
        if !cache.valid || cache.hour_now != hour_now || now < cache.base_now {
            cache.scores.clear();
            cache.has_future.clear();
            cache.base_now = now;
            cache.hour_now = hour_now;
            for (k, v) in &self.picks {
                let mut sum = 0.0;
                let mut future = false;
                for &t in v {
                    if t > now {
                        future = true;
                    }
                    let age = ((now - t) / 86_400.0).max(0.0);
                    let decay = (-age / HALF_LIFE_DAYS).exp2();
                    let h = crate::time::hour(t);
                    let d = (h as i32 - hour_now as i32).rem_euclid(24);
                    let near = d <= 1 || d >= 23;
                    sum += decay * if near { 1.5 } else { 1.0 };
                }
                if future {
                    cache.has_future.insert(k.clone());
                } else {
                    cache.scores.insert(k.clone(), sum);
                }
            }
            cache.valid = true;
        }
        if let Some(&base) = cache.scores.get(id) {
            let scale = (-(now - cache.base_now) / HALF_LIFE_SECS).exp2();
            return base * scale;
        }
        if cache.has_future.contains(id) {
            drop(cache);
            return self.score(id, now, hour_now, crate::time::hour);
        }
        0.0
    }

    pub fn count(&self, id: &str) -> usize {
        self.picks.get(id).map_or(0, |v| v.len())
    }

    pub fn forget(&mut self, id: &str) {
        self.picks.remove(id);
        self.cache.get_mut().valid = false;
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

    #[test]
    fn cached_score_local_matches_uncached_across_time_and_future() {
        let mut h = History::default();
        let now = 1_760_000_000.0;
        let hour_now = crate::time::hour(now);
        for k in 0..15 {
            h.pick("past", now - (k as f64) * 3700.0);
        }
        h.pick("future", now + 600.0);
        let later = now + 30.0;
        if crate::time::hour(later) == hour_now {
            let expected_past = h.score("past", later, hour_now, crate::time::hour);
            let _ = h.score_local_at("past", now, hour_now);
            let got_past = h.score_local_at("past", later, hour_now);
            assert!(
                (got_past - expected_past).abs() < 1e-12,
                "got={got_past} expected={expected_past}"
            );
            let expected_future = h.score("future", later, hour_now, crate::time::hour);
            let got_future = h.score_local_at("future", later, hour_now);
            assert!((got_future - expected_future).abs() < 1e-12);
        }
        let next_hour = now + 3600.0;
        let nh = crate::time::hour(next_hour);
        let expected_nh = h.score("past", next_hour, nh, crate::time::hour);
        let got_nh = h.score_local_at("past", next_hour, nh);
        assert!((got_nh - expected_nh).abs() < 1e-12);
        h.pick("past", next_hour);
        let after_pick = h.score("past", next_hour, nh, crate::time::hour);
        assert!((h.score_local_at("past", next_hour, nh) - after_pick).abs() < 1e-12);
    }
}
