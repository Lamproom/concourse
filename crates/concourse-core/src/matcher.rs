//! Fuzzy matching and ranking, on nucleo's matcher (Helix's).
//!
//! A row's score is how well the query matches its title (its other words
//! count for less), times its source's weight, plus its own boost (a red
//! task, a recent file) and how often and when you picked it before.

use crate::item::{Item, Source};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::cell::RefCell;

pub struct Ranker {
    matcher: Matcher,
    pattern: Pattern,
    raw_query: String,
    query: String,
    per: f64,
    hay_ceil: f64,
    empty: bool,
    buf: Vec<char>,
    lower_buf: String,
    hay_buf: String,
    words: Vec<String>,
    rated_buf: Vec<(usize, usize, f64)>,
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
        let trimmed = query.trim();
        let q = trimmed.to_lowercase();
        let per = query_per(&q);
        let empty = q.is_empty();
        let pattern = Pattern::parse(trimmed, CaseMatching::Smart, Normalization::Smart);
        let hay_ceil = pattern_hay_ceil(&pattern, per);
        Ranker {
            matcher: Matcher::new(config),
            pattern,
            raw_query: trimmed.to_string(),
            query: q,
            per,
            hay_ceil,
            empty,
            buf: vec![],
            lower_buf: String::new(),
            hay_buf: String::new(),
            words: vec![],
            rated_buf: vec![],
        }
    }

    /// Reparses a new query while reusing the matcher slab and scratch buffers.
    pub fn reparse(&mut self, query: &str) {
        let trimmed = query.trim();
        if self.raw_query == trimmed {
            return;
        }
        self.raw_query.clear();
        self.raw_query.push_str(trimmed);
        self.query.clear();
        for c in trimmed.chars() {
            self.query.extend(c.to_lowercase());
        }
        self.per = query_per(&self.query);
        self.empty = self.query.is_empty();
        self.pattern
            .reparse(trimmed, CaseMatching::Smart, Normalization::Smart);
        self.hay_ceil = pattern_hay_ceil(&self.pattern, self.per);
    }

    pub fn is_empty(&self) -> bool {
        self.empty
    }

    /// The raw match score of `hay`, if the query matches it at all.
    pub fn score(&mut self, hay: &str) -> Option<u32> {
        if self.empty {
            return Some(0);
        }
        self.pattern
            .score(Utf32Str::new(hay, &mut self.buf), &mut self.matcher)
    }

    /// The raw match score of an already-classified [`Utf32Str`].
    pub fn score_utf32(&mut self, hay: Utf32Str<'_>) -> Option<u32> {
        if self.empty {
            return Some(0);
        }
        self.pattern.score(hay, &mut self.matcher)
    }

    /// How well the query matches a row, from 0 (not at all) up; `None`
    /// when it does not match. Normalized by the query's length, so sources
    /// compare.
    pub fn rate(&mut self, title: &str, hay: &str) -> Option<f64> {
        self.rate_parts(title, hay, "")
    }

    /// Like [`rate`], scoring `hay` and `extra_hay` together without forcing
    /// callers to allocate a combined string for every candidate.
    pub fn rate_parts(&mut self, title: &str, hay: &str, extra_hay: &str) -> Option<f64> {
        if self.empty {
            return Some(0.0);
        }
        let per = self.per;
        let t = self
            .pattern
            .score(Utf32Str::new(title, &mut self.buf), &mut self.matcher)
            .map(|s| s as f64 / per);
        let h = if t.is_some_and(|ts| ts >= self.hay_ceil)
            || (hay.is_empty() && extra_hay.is_empty())
        {
            None
        } else if extra_hay.is_empty() {
            self.pattern
                .score(Utf32Str::new(hay, &mut self.buf), &mut self.matcher)
                .map(|s| 0.6 * s as f64 / per)
        } else if hay.is_empty() {
            self.pattern
                .score(Utf32Str::new(extra_hay, &mut self.buf), &mut self.matcher)
                .map(|s| 0.6 * s as f64 / per)
        } else {
            self.hay_buf.clear();
            self.hay_buf.reserve(hay.len() + 1 + extra_hay.len());
            self.hay_buf.push_str(hay);
            self.hay_buf.push(' ');
            self.hay_buf.push_str(extra_hay);
            self.pattern
                .score(
                    Utf32Str::new(&self.hay_buf, &mut self.buf),
                    &mut self.matcher,
                )
                .map(|s| 0.6 * s as f64 / per)
        };
        let base = match (t, h) {
            (None, None) => return None,
            (a, b) => a.unwrap_or(0.0).max(b.unwrap_or(0.0)),
        };
        let bonus = title_bonus(title, &self.query, &mut self.lower_buf);
        Some(base + bonus)
    }
}

fn query_per(q_lower: &str) -> f64 {
    16.0 * q_lower.chars().filter(|c| !c.is_whitespace()).count() as f64
}

/// Exact upper bound on `0.6 * raw_score(hay) / per` for nucleo's `Config::DEFAULT`
/// and `match_paths()` (`prefer_prefix == false`): SCORE_MATCH=16, max bonus=10,
/// BONUS_FIRST_CHAR_MULTIPLIER=2 => at most `26 * needle_chars + 10` per positive atom.
fn pattern_hay_ceil(pattern: &Pattern, per: f64) -> f64 {
    if per <= 0.0 {
        return f64::INFINITY;
    }
    let max_raw: u32 = pattern
        .atoms
        .iter()
        .filter(|a| !a.negative)
        .map(|a| {
            let n = a.needle_text().len() as u32;
            26u32.saturating_mul(n).saturating_add(10)
        })
        .sum();
    0.6 * (max_raw as f64) / per
}

fn title_bonus(title: &str, query_lower: &str, lower_buf: &mut String) -> f64 {
    if title.is_ascii() && query_lower.is_ascii() {
        let tb = title.as_bytes();
        let qb = query_lower.as_bytes();
        if tb.len() >= qb.len() && tb[..qb.len()].eq_ignore_ascii_case(qb) {
            return 0.6;
        }
        if tb
            .split(|b| !b.is_ascii_alphanumeric())
            .any(|w| w.len() >= qb.len() && w[..qb.len()].eq_ignore_ascii_case(qb))
        {
            return 0.3;
        }
        return 0.0;
    }
    lower_buf.clear();
    for c in title.chars() {
        lower_buf.extend(c.to_lowercase());
    }
    if lower_buf.starts_with(query_lower) {
        0.6
    } else if lower_buf
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w.starts_with(query_lower))
    {
        0.3
    } else {
        0.0
    }
}

fn whole_match_ascii(title: &str, hay: &str, extra_hay: &str, words: &[String]) -> bool {
    words.iter().all(|w| {
        crate::docs::contains_lower(title, w)
            || crate::docs::contains_lower(hay, w)
            || (!extra_hay.is_empty() && crate::docs::contains_lower(extra_hay, w))
    })
}

/// Borrowed descriptor for ranking raw domain items without building [`Item`].
#[derive(Debug, Clone, Copy)]
pub struct Candidate<'a> {
    pub title: &'a str,
    pub hay: &'a str,
    pub extra_hay: &'a str,
    pub source: Source,
    pub boost: f64,
}

thread_local! {
    static DEFAULT_RANKER: RefCell<Ranker> = RefCell::new(Ranker::new(""));
    static PATH_RANKER: RefCell<Ranker> = RefCell::new(Ranker::paths(""));
    static DEFAULT_HL: RefCell<Highlighter> = RefCell::new(Highlighter::new(""));
}

/// Runs `f` with a reusable thread-local default [`Ranker`].
pub(crate) fn with_default_ranker<R>(query: &str, f: impl FnOnce(&mut Ranker) -> R) -> R {
    DEFAULT_RANKER.with(|cell| {
        if let Ok(mut r) = cell.try_borrow_mut() {
            r.reparse(query);
            f(&mut r)
        } else {
            let mut r = Ranker::new(query);
            f(&mut r)
        }
    })
}

/// Runs `f` with a reusable thread-local path [`Ranker`].
pub fn with_path_ranker<R>(query: &str, f: impl FnOnce(&mut Ranker) -> R) -> R {
    PATH_RANKER.with(|cell| {
        if let Ok(mut r) = cell.try_borrow_mut() {
            r.reparse(query);
            f(&mut r)
        } else {
            let mut r = Ranker::paths(query);
            f(&mut r)
        }
    })
}

const PAR_RANK_MIN: usize = 1024;
const PAR_RANK_LONG_MIN_ITEMS: usize = 32;
const PAR_RANK_LONG_MIN_BYTES: usize = 64 * 1024;

type RankPart = (f64, Vec<(usize, usize, f64)>);
type CandPart<'a> = (f64, Vec<(usize, usize, f64, Candidate<'a>)>);

fn rank_chunk_size(len: usize, total_bytes: usize) -> usize {
    if total_bytes >= PAR_RANK_LONG_MIN_BYTES {
        8
    } else {
        (len / 24).clamp(128, 512)
    }
}

fn sum_capped<I: IntoIterator<Item = usize>>(iter: I, cap: usize) -> usize {
    let mut total = 0usize;
    for n in iter {
        total = total.saturating_add(n);
        if total >= cap {
            return cap;
        }
    }
    total
}

/// Ranks `items` for `query`: indexes of the rows that match, best first.
/// `seen` is each row's history score (see `history`).
///
/// When some row matches well, rows that match only with scattered letters
/// ("Voxtype Configuration" for `concourse`) are left out: history must not
/// lift them over the row that was meant.
pub fn rank(items: &[Item], query: &str, seen: impl Fn(&Item) -> f64) -> Vec<usize> {
    rank_top(items, query, usize::MAX, seen)
}

/// Like [`rank`], returning at most the top `limit` indices using partial
/// selection when `limit` is smaller than the match count.
pub fn rank_top(
    items: &[Item],
    query: &str,
    limit: usize,
    seen: impl Fn(&Item) -> f64,
) -> Vec<usize> {
    if limit == 0 || items.is_empty() {
        return vec![];
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        let mut scored: Vec<(usize, usize, f64)> = items
            .iter()
            .enumerate()
            .map(|(i, it)| (i, i, it.boost + seen(it)))
            .collect();
        return select_top(scored.as_mut_slice(), limit);
    }
    let total_bytes = if items.len() >= PAR_RANK_LONG_MIN_ITEMS {
        sum_capped(items.iter().map(|it| it.hay.len()), PAR_RANK_LONG_MIN_BYTES)
    } else {
        0
    };
    let use_par = items.len() >= PAR_RANK_MIN
        || (items.len() >= PAR_RANK_LONG_MIN_ITEMS && total_bytes >= PAR_RANK_LONG_MIN_BYTES);
    if use_par {
        return rank_items_parallel(items, trimmed, total_bytes, limit, seen);
    }
    rank_candidates_top(
        items.iter().enumerate().map(|(i, it)| {
            (
                i,
                Candidate {
                    title: &it.title,
                    hay: &it.hay,
                    extra_hay: "",
                    source: it.source,
                    boost: it.boost,
                },
            )
        }),
        trimmed,
        limit,
        |i| seen(&items[i]),
    )
}

fn rank_items_parallel(
    items: &[Item],
    trimmed: &str,
    total_bytes: usize,
    limit: usize,
    seen: impl Fn(&Item) -> f64,
) -> Vec<usize> {
    let chunk_size = rank_chunk_size(items.len(), total_bytes);
    let num_chunks = items.len().div_ceil(chunk_size);
    let partials: Vec<RankPart> = crate::pool::map_chunks(num_chunks, 5, |ci| {
        let base = ci * chunk_size;
        let end = (base + chunk_size).min(items.len());
        with_default_ranker(trimmed, |r| {
            let mut out = Vec::new();
            let mut best = 0.0f64;
            for (li, it) in items[base..end].iter().enumerate() {
                if let Some(m) = r.rate_parts(&it.title, &it.hay, "") {
                    if m > best {
                        best = m;
                    }
                    let idx = base + li;
                    out.push((idx, idx, m));
                }
            }
            (best, out)
        })
    });
    let best = partials.iter().map(|(b, _)| *b).fold(0.0f64, f64::max);
    let need_floor_words = trimmed.chars().count() >= 3;
    let floor = if need_floor_words && best >= STRONG {
        best * KEEP_SHARE
    } else {
        0.0
    };
    let words: Vec<String> = if floor > 0.0 {
        trimmed
            .split_whitespace()
            .map(|w| w.to_lowercase())
            .collect()
    } else {
        vec![]
    };
    let mut rated = Vec::new();
    if floor > 0.0 && partials.len() > 1 {
        let below_bytes = sum_capped(
            partials.iter().flat_map(|(_, part)| {
                part.iter()
                    .filter(|(_, _, m)| *m < floor)
                    .map(|(i, _, _)| items[*i].hay.len())
            }),
            PAR_RANK_LONG_MIN_BYTES,
        );
        if below_bytes >= PAR_RANK_LONG_MIN_BYTES {
            let words_ref = &words;
            let kept_parts: Vec<Vec<(usize, usize, f64)>> =
                crate::pool::map_chunks(partials.len(), 5, |ci| {
                    let mut kept = Vec::new();
                    for &(i, pos, m) in &partials[ci].1 {
                        let it = &items[i];
                        if m >= floor || whole_match_ascii(&it.title, &it.hay, "", words_ref) {
                            kept.push((i, pos, m));
                        }
                    }
                    kept
                });
            for kept in kept_parts {
                for (i, pos, m) in kept {
                    let it = &items[i];
                    let score = m * it.source.weight() * 10.0 + it.boost + seen(it).min(6.0);
                    rated.push((i, pos, score));
                }
            }
            return select_top(rated.as_mut_slice(), limit);
        }
    }
    for (_, part) in partials {
        for (i, pos, m) in part {
            let it = &items[i];
            if m >= floor || (floor > 0.0 && whole_match_ascii(&it.title, &it.hay, "", &words)) {
                let score = m * it.source.weight() * 10.0 + it.boost + seen(it).min(6.0);
                rated.push((i, pos, score));
            }
        }
    }
    select_top(rated.as_mut_slice(), limit)
}

/// Ranks only the subset of `items` named by `indices`, returning matched
/// indices into `items`, best first.
pub fn rank_indices(
    items: &[Item],
    indices: &[usize],
    query: &str,
    seen: impl Fn(&Item) -> f64,
) -> Vec<usize> {
    rank_indices_top(items, indices, query, usize::MAX, seen)
}

/// Like [`rank_indices`], returning at most the top `limit` indices.
pub fn rank_indices_top(
    items: &[Item],
    indices: &[usize],
    query: &str,
    limit: usize,
    seen: impl Fn(&Item) -> f64,
) -> Vec<usize> {
    if limit == 0 || indices.is_empty() {
        return vec![];
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        let mut scored: Vec<(usize, usize, f64)> = indices
            .iter()
            .enumerate()
            .filter_map(|(pos, &i)| items.get(i).map(|it| (i, pos, it.boost + seen(it))))
            .collect();
        return select_top(scored.as_mut_slice(), limit);
    }
    let total_bytes = if indices.len() >= PAR_RANK_LONG_MIN_ITEMS {
        sum_capped(
            indices
                .iter()
                .filter_map(|&i| items.get(i).map(|it| it.hay.len())),
            PAR_RANK_LONG_MIN_BYTES,
        )
    } else {
        0
    };
    let use_par = indices.len() >= PAR_RANK_MIN
        || (indices.len() >= PAR_RANK_LONG_MIN_ITEMS && total_bytes >= PAR_RANK_LONG_MIN_BYTES);
    if use_par {
        let chunk_size = rank_chunk_size(indices.len(), total_bytes);
        let num_chunks = indices.len().div_ceil(chunk_size);
        let partials: Vec<RankPart> = crate::pool::map_chunks(num_chunks, 5, |ci| {
            let base = ci * chunk_size;
            let end = (base + chunk_size).min(indices.len());
            with_default_ranker(trimmed, |r| {
                let mut out = Vec::new();
                let mut best = 0.0f64;
                for (li, &i) in indices[base..end].iter().enumerate() {
                    let Some(it) = items.get(i) else { continue };
                    if let Some(m) = r.rate_parts(&it.title, &it.hay, "") {
                        if m > best {
                            best = m;
                        }
                        out.push((i, base + li, m));
                    }
                }
                (best, out)
            })
        });
        let best = partials.iter().map(|(b, _)| *b).fold(0.0f64, f64::max);
        let need_floor_words = trimmed.chars().count() >= 3;
        let floor = if need_floor_words && best >= STRONG {
            best * KEEP_SHARE
        } else {
            0.0
        };
        let words: Vec<String> = if floor > 0.0 {
            trimmed
                .split_whitespace()
                .map(|w| w.to_lowercase())
                .collect()
        } else {
            vec![]
        };
        let mut rated = Vec::new();
        if floor > 0.0 && partials.len() > 1 {
            let below_bytes = sum_capped(
                partials.iter().flat_map(|(_, part)| {
                    part.iter()
                        .filter(|(_, _, m)| *m < floor)
                        .map(|(i, _, _)| items[*i].hay.len())
                }),
                PAR_RANK_LONG_MIN_BYTES,
            );
            if below_bytes >= PAR_RANK_LONG_MIN_BYTES {
                let words_ref = &words;
                let kept_parts: Vec<Vec<(usize, usize, f64)>> =
                    crate::pool::map_chunks(partials.len(), 5, |ci| {
                        let mut kept = Vec::new();
                        for &(i, pos, m) in &partials[ci].1 {
                            let it = &items[i];
                            if m >= floor || whole_match_ascii(&it.title, &it.hay, "", words_ref) {
                                kept.push((i, pos, m));
                            }
                        }
                        kept
                    });
                for kept in kept_parts {
                    for (i, pos, m) in kept {
                        let it = &items[i];
                        let score = m * it.source.weight() * 10.0 + it.boost + seen(it).min(6.0);
                        rated.push((i, pos, score));
                    }
                }
                return select_top(rated.as_mut_slice(), limit);
            }
        }
        for (_, part) in partials {
            for (i, pos, m) in part {
                let it = &items[i];
                if m >= floor || (floor > 0.0 && whole_match_ascii(&it.title, &it.hay, "", &words))
                {
                    let score = m * it.source.weight() * 10.0 + it.boost + seen(it).min(6.0);
                    rated.push((i, pos, score));
                }
            }
        }
        return select_top(rated.as_mut_slice(), limit);
    }
    rank_candidates_top(
        indices.iter().filter_map(|&i| {
            items.get(i).map(|it| {
                (
                    i,
                    Candidate {
                        title: &it.title,
                        hay: &it.hay,
                        extra_hay: "",
                        source: it.source,
                        boost: it.boost,
                    },
                )
            })
        }),
        trimmed,
        limit,
        |i| seen(&items[i]),
    )
}

/// Ranks a slice of borrowed [`Candidate`] descriptors, scoring in parallel
/// when the slice is large or holds long excerpts (such as clipboard history).
pub fn rank_candidates_slice_top(
    candidates: &[(usize, Candidate<'_>)],
    query: &str,
    limit: usize,
    seen: impl Fn(usize) -> f64,
) -> Vec<usize> {
    if limit == 0 || candidates.is_empty() {
        return vec![];
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        let mut scored: Vec<(usize, usize, f64)> = candidates
            .iter()
            .enumerate()
            .map(|(pos, &(i, c))| (i, pos, c.boost + seen(i)))
            .collect();
        return select_top(scored.as_mut_slice(), limit);
    }
    let total_bytes: usize = if candidates.len() >= PAR_RANK_LONG_MIN_ITEMS {
        sum_capped(
            candidates
                .iter()
                .map(|(_, c)| c.hay.len() + c.extra_hay.len()),
            PAR_RANK_LONG_MIN_BYTES,
        )
    } else {
        0
    };
    let use_par = candidates.len() >= PAR_RANK_MIN
        || (candidates.len() >= PAR_RANK_LONG_MIN_ITEMS && total_bytes >= PAR_RANK_LONG_MIN_BYTES);
    if !use_par {
        return rank_candidates_serial(candidates.iter().copied(), trimmed, limit, seen);
    }
    let chunk_size = rank_chunk_size(candidates.len(), total_bytes);
    let num_chunks = candidates.len().div_ceil(chunk_size);
    let partials: Vec<CandPart<'_>> = crate::pool::map_chunks(num_chunks, 5, |ci| {
        let base = ci * chunk_size;
        let end = (base + chunk_size).min(candidates.len());
        with_default_ranker(trimmed, |r| {
            let mut out = Vec::new();
            let mut best = 0.0f64;
            for (li, &(i, c)) in candidates[base..end].iter().enumerate() {
                if let Some(m) = r.rate_parts(c.title, c.hay, c.extra_hay) {
                    if m > best {
                        best = m;
                    }
                    out.push((i, base + li, m, c));
                }
            }
            (best, out)
        })
    });
    let best = partials.iter().map(|(b, _)| *b).fold(0.0f64, f64::max);
    let need_floor_words = trimmed.chars().count() >= 3;
    let floor = if need_floor_words && best >= STRONG {
        best * KEEP_SHARE
    } else {
        0.0
    };
    let words: Vec<String> = if floor > 0.0 {
        trimmed
            .split_whitespace()
            .map(|w| w.to_lowercase())
            .collect()
    } else {
        vec![]
    };
    let mut rated = Vec::new();
    if floor > 0.0 && partials.len() > 1 {
        let below_bytes = sum_capped(
            partials.iter().flat_map(|(_, part)| {
                part.iter()
                    .filter(|(_, _, m, _)| *m < floor)
                    .map(|(_, _, _, c)| c.hay.len() + c.extra_hay.len())
            }),
            PAR_RANK_LONG_MIN_BYTES,
        );
        if below_bytes >= PAR_RANK_LONG_MIN_BYTES {
            let words_ref = &words;
            let kept_parts: Vec<Vec<(usize, usize, f64, Candidate<'_>)>> =
                crate::pool::map_chunks(partials.len(), 5, |ci| {
                    let mut kept = Vec::new();
                    for &(i, pos, m, c) in &partials[ci].1 {
                        if m >= floor || whole_match_ascii(c.title, c.hay, c.extra_hay, words_ref) {
                            kept.push((i, pos, m, c));
                        }
                    }
                    kept
                });
            for kept in kept_parts {
                for (i, pos, m, c) in kept {
                    let score = m * c.source.weight() * 10.0 + c.boost + seen(i).min(6.0);
                    rated.push((i, pos, score));
                }
            }
            return select_top(rated.as_mut_slice(), limit);
        }
    }
    for (_, part) in partials {
        for (i, pos, m, c) in part {
            if m >= floor || (floor > 0.0 && whole_match_ascii(c.title, c.hay, c.extra_hay, &words))
            {
                let score = m * c.source.weight() * 10.0 + c.boost + seen(i).min(6.0);
                rated.push((i, pos, score));
            }
        }
    }
    select_top(rated.as_mut_slice(), limit)
}

/// Ranks borrowed [`Candidate`] descriptors without constructing full [`Item`]s.
pub fn rank_candidates_top<'a>(
    iter: impl Iterator<Item = (usize, Candidate<'a>)>,
    query: &str,
    limit: usize,
    seen: impl Fn(usize) -> f64,
) -> Vec<usize> {
    if limit == 0 {
        return vec![];
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        let mut scored: Vec<(usize, usize, f64)> = iter
            .enumerate()
            .map(|(pos, (i, c))| (i, pos, c.boost + seen(i)))
            .collect();
        return select_top(scored.as_mut_slice(), limit);
    }
    if iter.size_hint().0 >= PAR_RANK_MIN {
        let collected: Vec<(usize, Candidate<'a>)> = iter.collect();
        return rank_candidates_slice_top(&collected, trimmed, limit, seen);
    }
    rank_candidates_serial(iter, trimmed, limit, seen)
}

fn rank_candidates_serial<'a>(
    iter: impl Iterator<Item = (usize, Candidate<'a>)>,
    trimmed: &str,
    limit: usize,
    seen: impl Fn(usize) -> f64,
) -> Vec<usize> {
    let run = |r: &mut Ranker| {
        r.reparse(trimmed);
        let mut meta: Vec<(usize, usize, f64, Candidate<'a>)> = Vec::new();
        let mut best = 0.0f64;
        for (pos, (i, c)) in iter.enumerate() {
            if let Some(m) = r.rate_parts(c.title, c.hay, c.extra_hay) {
                if m > best {
                    best = m;
                }
                meta.push((i, pos, m, c));
            }
        }
        let need_floor_words = trimmed.chars().count() >= 3;
        let floor = if need_floor_words && best >= STRONG {
            best * KEEP_SHARE
        } else {
            0.0
        };
        if floor > 0.0 {
            r.words.clear();
            for w in trimmed.split_whitespace() {
                r.words.push(w.to_lowercase());
            }
        }
        r.rated_buf.clear();
        for (i, pos, m, c) in meta {
            if m >= floor
                || (floor > 0.0 && whole_match_ascii(c.title, c.hay, c.extra_hay, &r.words))
            {
                let score = m * c.source.weight() * 10.0 + c.boost + seen(i).min(6.0);
                r.rated_buf.push((i, pos, score));
            }
        }
        select_top(r.rated_buf.as_mut_slice(), limit)
    };
    DEFAULT_RANKER.with(|cell| {
        if let Ok(mut r) = cell.try_borrow_mut() {
            run(&mut r)
        } else {
            let mut r = Ranker::new(trimmed);
            run(&mut r)
        }
    })
}

fn select_top(scored: &mut [(usize, usize, f64)], limit: usize) -> Vec<usize> {
    let cmp = |a: &(usize, usize, f64), b: &(usize, usize, f64)| {
        b.2.total_cmp(&a.2).then_with(|| a.1.cmp(&b.1))
    };
    let slice = if limit < scored.len() {
        scored.select_nth_unstable_by(limit, cmp);
        let top = &mut scored[..limit];
        top.sort_unstable_by(cmp);
        top
    } else {
        scored.sort_unstable_by(cmp);
        scored
    };
    slice.iter().map(|&(i, _, _)| i).collect()
}

/// Reusable matcher and pattern buffers for highlighting matched characters
/// across many rows for a single query.
pub struct Highlighter {
    matcher: Matcher,
    pattern: Pattern,
    empty: bool,
    buf: Vec<char>,
    raw: Vec<u32>,
}

impl Highlighter {
    pub fn new(query: &str) -> Highlighter {
        let q = query.trim();
        Highlighter {
            matcher: Matcher::new(Config::DEFAULT),
            pattern: Pattern::parse(q, CaseMatching::Smart, Normalization::Smart),
            empty: q.is_empty(),
            buf: vec![],
            raw: vec![],
        }
    }

    /// Reparses a new query while reusing the matcher slab and scratch buffers.
    pub fn reparse(&mut self, query: &str) {
        let q = query.trim();
        self.empty = q.is_empty();
        self.pattern
            .reparse(q, CaseMatching::Smart, Normalization::Smart);
    }

    pub fn is_empty(&self) -> bool {
        self.empty
    }

    /// Writes sorted, deduplicated matched character indices into `out`.
    pub fn indices(&mut self, title: &str, out: &mut Vec<usize>) {
        out.clear();
        if self.empty || title.is_empty() {
            return;
        }
        self.raw.clear();
        if self
            .pattern
            .indices(
                Utf32Str::new(title, &mut self.buf),
                &mut self.matcher,
                &mut self.raw,
            )
            .is_none()
        {
            return;
        }
        self.raw.sort_unstable();
        self.raw.dedup();
        out.extend(self.raw.iter().map(|&i| i as usize));
    }
}

/// Merges sorted, deduplicated character indices into inclusive-exclusive
/// `(start, end)` runs, reusing `out`.
pub fn merge_runs_into(indices: &[usize], out: &mut Vec<(usize, usize)>) {
    out.clear();
    for &i in indices {
        match out.last_mut() {
            Some((_, end)) if i == *end => *end = i + 1,
            Some((_, end)) if i < *end => {}
            _ => out.push((i, i + 1)),
        }
    }
}

/// Merges sorted, deduplicated character indices into inclusive-exclusive
/// `(start, end)` runs.
pub fn merge_runs(indices: &[usize]) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    merge_runs_into(indices, &mut runs);
    runs
}

/// Character indexes in `title` matched by `query`, sorted and deduplicated.
pub fn match_indices(title: &str, query: &str) -> Vec<usize> {
    let mut out = vec![];
    DEFAULT_HL.with(|cell| {
        if let Ok(mut h) = cell.try_borrow_mut() {
            h.reparse(query);
            h.indices(title, &mut out);
        } else {
            let mut h = Highlighter::new(query);
            h.indices(title, &mut out);
        }
    });
    out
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

        let mut hl = Highlighter::new("cb");
        let mut buf = vec![];
        hl.indices("concourse-board", &mut buf);
        assert_eq!(buf, match_indices("concourse-board", "cb"));
        hl.indices("clipboard", &mut buf);
        assert_eq!(buf, match_indices("clipboard", "cb"));
        assert_eq!(merge_runs(&[]), vec![]);
        assert_eq!(
            merge_runs(&[0, 1, 2, 5, 6, 9]),
            vec![(0, 3), (5, 7), (9, 10)]
        );
        assert_eq!(merge_runs(&[2, 2, 3]), vec![(2, 4)]);
    }

    #[test]
    fn rank_indices_filters_without_reindexing() {
        let items = vec![app("alpha"), app("beta"), app("alphabet")];
        assert_eq!(rank_indices(&items, &[1, 2], "alp", |_| 0.0), vec![2]);
    }

    #[test]
    fn empty_query_orders_by_history() {
        let items = vec![app("a"), app("b")];
        let order = rank(&items, "", |it| if it.title == "b" { 1.0 } else { 0.0 });
        assert_eq!(order, vec![1, 0]);
    }

    #[test]
    fn hay_ceil_matches_unpruned_rate_parts() {
        let queries = [
            "dep",
            "deploy config",
            "CamelCase",
            "^foo",
            "bar$",
            "'sub",
            "!not dep",
            "!dep",
            "café",
            "a b c d",
            "ConcourseBoard",
        ];
        let rows = [
            ("Deploy", "deployment notes and scripts", "extra deploy"),
            ("deploy config", "unrelated long haystack deploy config", ""),
            ("CamelCaseTool", "camel case tool description", "more text"),
            ("foo bar baz", "bar foo", "café bar"),
            ("unrelated", "dep deploy configuration café foo bar", "dep"),
            ("not here", "nothing matches", ""),
            ("dep", "dep dep dep deploy deployment", "extra"),
        ];
        for q in queries {
            let mut r = Ranker::new(q);
            for (title, hay, extra) in rows {
                let pruned = r.rate_parts(title, hay, extra);
                // Unpruned reference using the exact same Ranker with hay_ceil disabled.
                let mut ref_r = Ranker::new(q);
                ref_r.hay_ceil = f64::INFINITY;
                let unpruned = ref_r.rate_parts(title, hay, extra);
                assert_eq!(pruned, unpruned, "q={q:?} title={title:?}");
            }
        }
    }

    #[test]
    fn parallel_rank_matches_serial() {
        let items: Vec<Item> = (0..1500)
            .map(|i| {
                Item::new(
                    format!("id:{i}"),
                    Source::App,
                    format!("Item {i} deploy app"),
                )
                .hay(format!("notes service cluster {} config", i % 17))
            })
            .collect();
        let par = rank_top(&items, "deploy", 40, |it| (it.id.len() % 3) as f64 * 0.5);
        let ser = rank_candidates_serial(
            items.iter().enumerate().map(|(i, it)| {
                (
                    i,
                    Candidate {
                        title: &it.title,
                        hay: &it.hay,
                        extra_hay: "",
                        source: it.source,
                        boost: it.boost,
                    },
                )
            }),
            "deploy",
            40,
            |i| (items[i].id.len() % 3) as f64 * 0.5,
        );
        assert_eq!(par, ser);
    }

    #[test]
    fn parallel_scattered_floor_matches_serial() {
        let mut scattered = String::with_capacity(64 * 1024);
        scattered.push_str("d e p l o y c o n f i g ");
        while scattered.len() + 64 < 64 * 1024 {
            scattered.push_str("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef");
        }
        let items: Vec<Item> = (0..100)
            .map(|i| {
                let (title, hay) = if i == 50 {
                    ("deploy config", "exact match".to_string())
                } else if i == 75 {
                    ("notes", format!("{} deploy config", &scattered[..1000]))
                } else {
                    ("notes", scattered.clone())
                };
                Item::new(format!("clip:{i}"), Source::Clip, title).hay(hay)
            })
            .collect();
        let cands: Vec<(usize, Candidate<'_>)> = items
            .iter()
            .enumerate()
            .map(|(i, it)| {
                (
                    i,
                    Candidate {
                        title: &it.title,
                        hay: &it.hay,
                        extra_hay: "",
                        source: it.source,
                        boost: it.boost,
                    },
                )
            })
            .collect();
        let ser = rank_candidates_serial(cands.iter().copied(), "deploy config", 40, |_| 0.0);
        let par_items = rank_top(&items, "deploy config", 40, |_| 0.0);
        let par_cands = rank_candidates_slice_top(&cands, "deploy config", 40, |_| 0.0);
        let idx: Vec<usize> = (0..items.len()).collect();
        let par_idx = rank_indices_top(&items, &idx, "deploy config", 40, |_| 0.0);
        assert_eq!(par_items, ser);
        assert_eq!(par_cands, ser);
        assert_eq!(par_idx, ser);
        assert_eq!(ser, vec![50, 75]);
    }
}
