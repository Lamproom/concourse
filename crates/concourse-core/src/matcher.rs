//! Fuzzy matching and ranking, on nucleo's matcher (Helix's).
//!
//! A row's score is how well the query matches its title (its other words
//! count for less), times its source's weight, plus its own boost (a red
//! task, a recent file) and how often and when you picked it before.

use crate::item::Item;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

pub struct Ranker {
    matcher: Matcher,
    pattern: Pattern,
    query: String,
    buf: Vec<char>,
}

impl Ranker {
    pub fn new(query: &str) -> Ranker {
        Ranker::with(query, Config::DEFAULT)
    }

    /// For paths: `/` counts as a word boundary and the file name weighs
    /// more.
    pub fn paths(query: &str) -> Ranker {
        Ranker::with(query, Config::DEFAULT.match_paths())
    }

    fn with(query: &str, config: Config) -> Ranker {
        Ranker {
            matcher: Matcher::new(config),
            pattern: Pattern::parse(query, CaseMatching::Smart, Normalization::Smart),
            query: query.trim().to_lowercase(),
            buf: vec![],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.query.is_empty()
    }

    /// The raw match score of `hay`, if the query matches it at all.
    pub fn score(&mut self, hay: &str) -> Option<u32> {
        if self.query.is_empty() {
            return Some(0);
        }
        self.pattern
            .score(Utf32Str::new(hay, &mut self.buf), &mut self.matcher)
    }

    /// How well the query matches a row, from 0 (not at all) up; `None`
    /// when it does not match. Normalized by the query's length, so sources
    /// compare.
    pub fn rate(&mut self, title: &str, hay: &str) -> Option<f64> {
        if self.query.is_empty() {
            return Some(0.0);
        }
        let per = 16.0 * self.query.chars().filter(|c| !c.is_whitespace()).count() as f64;
        let t = self.score(title).map(|s| s as f64 / per);
        let h = if hay.is_empty() {
            None
        } else {
            self.score(hay).map(|s| 0.6 * s as f64 / per)
        };
        let base = match (t, h) {
            (None, None) => return None,
            (a, b) => a.unwrap_or(0.0).max(b.unwrap_or(0.0)),
        };
        let lower = title.to_lowercase();
        let bonus = if lower.starts_with(&self.query) {
            0.6
        } else if lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w.starts_with(&self.query))
        {
            0.3
        } else {
            0.0
        };
        Some(base + bonus)
    }
}

/// Ranks `items` for `query`: indexes of the rows that match, best first.
/// `seen` is each row's history score (see `history`).
///
/// When some row matches well, rows that match only with scattered letters
/// ("Voxtype Configuration" for `concourse`) are left out: history must not
/// lift them over the row that was meant.
pub fn rank(items: &[Item], query: &str, seen: impl Fn(&Item) -> f64) -> Vec<usize> {
    let mut r = Ranker::new(query);
    let rated: Vec<(usize, f64)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, it)| r.rate(&it.title, &it.hay).map(|m| (i, m)))
        .collect();
    let best = rated.iter().map(|(_, m)| *m).fold(0.0, f64::max);
    let floor = if query.trim().chars().count() >= 3 && best >= STRONG {
        best * KEEP_SHARE
    } else {
        0.0
    };
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    // Every word of the query appears as typed: a real match, whatever its
    // score.
    let whole = |it: &Item| {
        let (t, h) = (it.title.to_lowercase(), it.hay.to_lowercase());
        words
            .iter()
            .all(|w| t.contains(w.as_str()) || h.contains(w.as_str()))
    };
    let mut scored: Vec<(usize, f64)> = rated
        .into_iter()
        .filter(|(i, m)| *m >= floor || whole(&items[*i]))
        .map(|(i, m)| {
            let it = &items[i];
            let score = if r.is_empty() {
                it.boost + seen(it)
            } else {
                m * it.source.weight() * 10.0 + it.boost + seen(it).min(6.0)
            };
            (i, score)
        })
        .collect();
    // Stable: equal scores keep the sources' own order.
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored.into_iter().map(|(i, _)| i).collect()
}

/// Character indexes in `title` matched by `query`, sorted and deduplicated.
pub fn match_indices(title: &str, query: &str) -> Vec<usize> {
    let q = query.trim();
    if q.is_empty() || title.is_empty() {
        return vec![];
    }
    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = Pattern::parse(q, CaseMatching::Smart, Normalization::Smart);
    let mut buf = vec![];
    let mut raw = vec![];
    if pattern
        .indices(Utf32Str::new(title, &mut buf), &mut matcher, &mut raw)
        .is_none()
    {
        return vec![];
    }
    raw.sort_unstable();
    raw.dedup();
    raw.into_iter().map(|i| i as usize).collect()
}

/// A match this good (the query as a word in the title, about) is strong.
const STRONG: f64 = 0.9;
/// With a strong match, rows below this share of it are left out.
const KEEP_SHARE: f64 = 0.5;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::Source;

    fn app(t: &str) -> Item {
        Item::new(t, Source::App, t)
    }

    #[test]
    fn scattered_letters_give_way_to_a_real_match() {
        let items = vec![
            Item::new("a", Source::App, "Voxtype Configuration").hay("Voice-to-Text Settings"),
            Item::new("r", Source::Repo, "concourse").hay("~/Sites/concourse main"),
            Item::new("v", Source::App, "Volume Control"),
        ];
        let order = rank(
            &items,
            "concourse",
            |it| if it.id == "a" { 6.0 } else { 0.0 },
        );
        assert_eq!(order, vec![1]);
        // Without a strong match the loose ones stay.
        let order = rank(&items, "vxcf", |_| 0.0);
        assert!(order.contains(&0));
    }

    #[test]
    fn a_prefix_beats_a_scatter() {
        let items = vec![app("Screen Keyboard"), app("Steam"), app("System Monitor")];
        let order = rank(&items, "ste", |_| 0.0);
        assert_eq!(items[order[0]].title, "Steam");
    }

    #[test]
    fn history_breaks_ties_and_lifts() {
        let items = vec![app("Chrome (personal)"), app("Chrome (work)")];
        let order = rank(&items, "chrome", |it| {
            if it.title.contains("work") { 4.0 } else { 0.0 }
        });
        assert_eq!(items[order[0]].title, "Chrome (work)");
    }

    #[test]
    fn no_match_is_dropped() {
        let items = vec![app("kitty"), app("Steam")];
        assert_eq!(rank(&items, "zzz", |_| 0.0).len(), 0);
    }

    #[test]
    fn other_words_match_for_less() {
        let a = app("Screenshot a region").hay("capture snip print screen");
        let b = app("Capture One");
        let items = vec![a, b];
        let order = rank(&items, "capture", |_| 0.0);
        assert_eq!(items[order[0]].title, "Capture One");
        assert_eq!(order.len(), 2);
    }

    #[test]
    fn match_indices_returns_sorted_unique_chars() {
        assert_eq!(match_indices("concourse-board", "conc"), vec![0, 1, 2, 3]);
        assert!(match_indices("concourse", "").is_empty());
        assert!(match_indices("concourse", "zzz").is_empty());
    }

    #[test]
    fn empty_query_orders_by_history() {
        let items = vec![app("a"), app("b")];
        let order = rank(&items, "", |it| if it.title == "b" { 1.0 } else { 0.0 });
        assert_eq!(order, vec![1, 0]);
    }
}
