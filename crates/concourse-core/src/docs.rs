//! Markdown notes index for `~/Sites/notes`: pure directory walk and search
//! inside the ephemeral board process, so the always-running daemon stays at
//! zero extra RSS.

use crate::config::Notes;
use crate::paths;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

#[derive(Default)]
struct LowerCache(OnceLock<Arc<str>>);

impl std::fmt::Debug for LowerCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("LowerCache")
            .field(&self.0.get().is_some())
            .finish()
    }
}

impl Clone for LowerCache {
    fn clone(&self) -> Self {
        let next = OnceLock::new();
        if let Some(v) = self.0.get() {
            let _ = next.set(v.clone());
        }
        LowerCache(next)
    }
}

impl PartialEq for LowerCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// Files larger than this are skipped during the notes scan.
const MAX_NOTE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub level: u8,
    pub text: String,
    /// 1-based line number in the file.
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Doc {
    pub path: PathBuf,
    /// Path relative to the notes root (`digitalturbine/dt_kraken.md`).
    pub rel: String,
    /// Top-level folder under the notes root, or `"root"`.
    pub folder: String,
    /// Filename stem (`signet` for `signet.md`).
    pub stem: String,
    pub title: String,
    pub headings: Vec<Heading>,
    pub tags: Vec<String>,
    pub snippet: String,
    pub mtime: f64,
    pub bytes: u64,
    pub words: usize,
    pub body: String,
    /// Precomputed `"{rel} {headings} {tags}"` for zero-alloc search and row building.
    pub meta_hay: String,
    body_lower: LowerCache,
    mtime_nanos: u128,
    ctime: (i64, i64),
    ino: u64,
}

impl Doc {
    #[inline]
    fn body_lower(&self) -> &str {
        self.body_lower
            .0
            .get_or_init(|| Arc::<str>::from(self.body.to_lowercase()))
            .as_ref()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DocHit {
    pub doc_idx: usize,
    pub matched_line: Option<usize>,
    pub matched_heading: Option<String>,
    pub matched_excerpt: String,
    pub score: f64,
}

/// Scans `cfg.root` recursively for notes matching `cfg.extensions`, skipping
/// dotfiles and excluded path names. Returns newest mtime first.
pub fn scan(cfg: &Notes) -> Vec<Doc> {
    scan_incremental(cfg, &[])
}

/// Like [`scan`], reusing parsed [`Doc`] entries from `prev` whenever
/// `(path, rel, mtime_nanos, ctime, len, ino)` matches.
pub fn scan_incremental(cfg: &Notes, prev: &[Doc]) -> Vec<Doc> {
    let root = paths::expand(&cfg.root);
    if !root.is_dir() {
        return vec![];
    }
    let excludes: Vec<ExcludePat<'_>> = cfg
        .exclude
        .iter()
        .map(|x| x.trim().trim_matches('/'))
        .filter(|x| !x.is_empty())
        .map(|raw| ExcludePat {
            raw,
            mid: raw.contains('/').then(|| format!("/{raw}/")),
        })
        .collect();
    let prev_map: HashMap<&Path, &Doc> = prev.iter().map(|d| (d.path.as_path(), d)).collect();
    let mut out = Vec::with_capacity(prev.len());
    let mut pending = Vec::new();
    let mut rel_buf = String::with_capacity(64);
    walk(
        &root,
        &mut rel_buf,
        cfg,
        &excludes,
        &prev_map,
        &mut out,
        &mut pending,
    );
    if pending.len() >= 16 {
        let chunk_size = (pending.len() / 24).clamp(4, 32);
        let num_chunks = pending.len().div_ceil(chunk_size);
        let built: Vec<Vec<Doc>> = crate::pool::map_chunks(num_chunks, 5, |ci| {
            let start = ci * chunk_size;
            let end = (start + chunk_size).min(pending.len());
            pending[start..end]
                .iter()
                .filter_map(read_and_build_doc)
                .collect()
        });
        for part in built {
            out.extend(part);
        }
    } else {
        out.extend(pending.iter().filter_map(read_and_build_doc));
    }
    out.sort_by(|a, b| b.mtime.total_cmp(&a.mtime).then_with(|| a.rel.cmp(&b.rel)));
    out
}

struct ExcludePat<'a> {
    raw: &'a str,
    mid: Option<String>,
}

struct PendingDoc {
    path: PathBuf,
    rel: String,
    len: u64,
    mtime_nanos: u128,
    ctime: (i64, i64),
    ino: u64,
}

fn read_and_build_doc(p: &PendingDoc) -> Option<Doc> {
    let bytes_raw = std::fs::read(&p.path).ok()?;
    if bytes_raw.contains(&0) {
        return None;
    }
    let body = String::from_utf8(bytes_raw).ok()?;
    let mtime = (p.mtime_nanos as f64) * 1e-9;
    let mut doc = build_doc(p.path.clone(), p.rel.clone(), body, mtime, p.len);
    doc.mtime_nanos = p.mtime_nanos;
    doc.ctime = p.ctime;
    doc.ino = p.ino;
    Some(doc)
}

fn meta_ctime(meta: &std::fs::Metadata) -> (i64, i64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.ctime(), meta.ctime_nsec())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        (0, 0)
    }
}

fn meta_ino(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

fn meta_mtime_nanos(meta: &std::fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

fn excluded(name: &str, rel: &str, list: &[ExcludePat<'_>]) -> bool {
    if name.starts_with('.') {
        return true;
    }
    list.iter().any(|p| {
        name == p.raw
            || rel == p.raw
            || rel.strip_prefix(p.raw).is_some_and(|r| r.starts_with('/'))
            || match &p.mid {
                Some(mid) => {
                    rel.contains(mid.as_str())
                        || rel.strip_suffix(p.raw).is_some_and(|r| r.ends_with('/'))
                }
                None => rel.split('/').any(|seg| seg == p.raw),
            }
    })
}

fn walk(
    dir: &Path,
    rel_prefix: &mut String,
    cfg: &Notes,
    excludes: &[ExcludePat<'_>],
    prev_map: &HashMap<&Path, &Doc>,
    out: &mut Vec<Doc>,
    pending: &mut Vec<PendingDoc>,
) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let base_len = rel_prefix.len();
    for ent in rd.flatten() {
        let name_os = ent.file_name();
        let name = name_os.to_string_lossy();
        rel_prefix.truncate(base_len);
        if base_len > 0 {
            rel_prefix.push('/');
        }
        rel_prefix.push_str(&name);
        if excluded(&name, rel_prefix, excludes) {
            continue;
        }
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        let path = ent.path();
        if ft.is_dir() {
            walk(&path, rel_prefix, cfg, excludes, prev_map, out, pending);
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        let has_ext = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| cfg.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)));
        if !has_ext {
            continue;
        }
        let Ok(meta) = ent.metadata() else {
            continue;
        };
        let len = meta.len();
        if len > MAX_NOTE_BYTES {
            continue;
        }
        let mtime_nanos = meta_mtime_nanos(&meta);
        let ctime = meta_ctime(&meta);
        let ino = meta_ino(&meta);
        if let Some(&old) = prev_map.get(path.as_path())
            && old.rel == *rel_prefix
            && old.mtime_nanos == mtime_nanos
            && old.ctime == ctime
            && old.bytes == len
            && old.ino == ino
        {
            out.push(old.clone());
            continue;
        }
        pending.push(PendingDoc {
            path,
            rel: rel_prefix.clone(),
            len,
            mtime_nanos,
            ctime,
            ino,
        });
    }
    rel_prefix.truncate(base_len);
}

#[inline]
fn count_words(s: &str) -> usize {
    if !s.is_ascii() {
        return s.split_whitespace().count();
    }
    let mut words = 0usize;
    let mut in_word = false;
    for &b in s.as_bytes() {
        let ws = matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r');
        if !ws && !in_word {
            words += 1;
        }
        in_word = !ws;
    }
    words
}

/// Follows fenced code blocks down a note, where `# comment` is no heading.
#[derive(Default)]
pub struct Fence(Option<(char, usize)>);

impl Fence {
    /// Whether this trimmed line is a fence or inside one.
    pub fn holds(&mut self, line: &str) -> bool {
        let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = mark.map_or(0, |m| line.chars().take_while(|c| *c == m).count());
        match self.0 {
            Some((m, n)) => {
                // Only a bare fence at least as long closes it.
                if mark == Some(m) && run >= n && line.len() == run {
                    self.0 = None;
                }
                true
            }
            // Backticks after the opening ones make it inline code: ```x```.
            None if run >= 3 && !(mark == Some('`') && line[run..].contains('`')) => {
                self.0 = mark.map(|m| (m, run));
                true
            }
            None => false,
        }
    }
}

/// Parses one note's metadata from its body. Pure helper for tests and scan.
pub fn build_doc(path: PathBuf, rel: String, body: String, mtime: f64, bytes: u64) -> Doc {
    let folder = rel
        .split_once('/')
        .map(|(f, _)| f.to_string())
        .unwrap_or_else(|| "root".into());
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| rel.clone());

    let (fm_title, fm_tags, start_line) = parse_frontmatter(&body);
    let mut headings: Vec<Heading> = vec![];
    let mut tags = fm_tags;
    let mut first_h1: Option<String> = None;
    let mut snippet = String::new();
    let mut fence = Fence::default();
    let mut words = 0usize;

    for (idx, raw) in body.lines().enumerate() {
        words += count_words(raw);
        let line_no = idx + 1;
        if line_no <= start_line {
            continue;
        }
        let trimmed = raw.trim();
        if fence.holds(trimmed) {
            continue;
        }
        if let Some((lvl, text)) = parse_heading_slice(trimmed) {
            let text_owned = text.to_string();
            if lvl == 1 && first_h1.is_none() {
                first_h1 = Some(text_owned.clone());
            }
            headings.push(Heading {
                level: lvl,
                text: text_owned,
                line: line_no,
            });
            continue;
        }
        if trimmed.as_bytes().contains(&b'#') {
            extract_hashtags_into(trimmed, &mut tags);
        }
        if snippet.is_empty() && !trimmed.is_empty() && trimmed != "---" && !is_tag_only(trimmed) {
            snippet =
                crate::text::one_line(trimmed.trim_start_matches(['-', '*', '>', ' ', '\t']), 110);
        }
    }

    let title = fm_title
        .filter(|t| !t.is_empty())
        .or(first_h1)
        .unwrap_or_else(|| pretty_stem(&stem));

    let mut meta_hay = String::with_capacity(
        rel.len()
            + headings.iter().map(|h| h.text.len() + 1).sum::<usize>()
            + tags.iter().map(|t| t.len() + 1).sum::<usize>()
            + 2,
    );
    meta_hay.push_str(&rel);
    meta_hay.push(' ');
    for (i, h) in headings.iter().enumerate() {
        if i > 0 {
            meta_hay.push(' ');
        }
        meta_hay.push_str(&h.text);
    }
    meta_hay.push(' ');
    for (i, t) in tags.iter().enumerate() {
        if i > 0 {
            meta_hay.push(' ');
        }
        meta_hay.push_str(t);
    }

    Doc {
        path,
        rel,
        folder,
        stem,
        title,
        headings,
        tags,
        snippet,
        mtime,
        bytes,
        words,
        body,
        meta_hay,
        body_lower: LowerCache::default(),
        mtime_nanos: 0,
        ctime: (0, 0),
        ino: 0,
    }
}

fn parse_frontmatter(body: &str) -> (Option<String>, Vec<String>, usize) {
    let mut lines = body.lines().enumerate();
    let Some((_, first)) = lines.next() else {
        return (None, vec![], 0);
    };
    if first.trim() != "---" {
        return (None, vec![], 0);
    }
    let mut title = None;
    let mut tags = vec![];
    let mut in_tags = false;
    for (idx, line) in lines {
        let t = line.trim();
        if t == "---" {
            return (title, tags, idx + 1);
        }
        if let Some(rest) = t.strip_prefix("title:") {
            let v = rest.trim().trim_matches(['"', '\'']).trim();
            if !v.is_empty() {
                title = Some(v.to_string());
            }
            in_tags = false;
        } else if let Some(rest) = t.strip_prefix("tags:") {
            let v = rest.trim();
            if v.is_empty() {
                in_tags = true;
            } else {
                for tok in v
                    .trim_matches(['[', ']'])
                    .split([',', ' '])
                    .map(|s| s.trim().trim_matches('#').to_lowercase())
                    .filter(|s| !s.is_empty())
                {
                    if !tags.contains(&tok) {
                        tags.push(tok);
                    }
                }
                in_tags = false;
            }
        } else if in_tags && let Some(item) = t.strip_prefix('-') {
            let v = item.trim().trim_matches('#').to_lowercase();
            if !v.is_empty() && !tags.contains(&v) {
                tags.push(v);
            }
        } else {
            for tag in extract_hashtags(t) {
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
            }
            in_tags = false;
        }
    }
    // Unclosed frontmatter: treat as plain body.
    (None, vec![], 0)
}

/// Zero-alloc heading parser returning `(level, text_slice)`.
pub(crate) fn parse_heading_slice(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim();
    if text.is_empty() {
        return None;
    }
    Some((hashes as u8, text))
}

/// Parses a Markdown ATX heading (`# Title`), ignoring `#hashtag` lines.
pub fn parse_heading_line(trimmed: &str) -> Option<(u8, String)> {
    parse_heading_slice(trimmed).map(|(lvl, text)| (lvl, text.to_string()))
}

fn is_tag_only(trimmed: &str) -> bool {
    let mut any = false;
    for p in trimmed.split_whitespace() {
        any = true;
        if !(p.starts_with('#') && p.len() > 1 && !p.starts_with("##")) {
            return false;
        }
    }
    any
}

fn extract_hashtags_into(line: &str, out: &mut Vec<String>) {
    if !line.as_bytes().contains(&b'#') {
        return;
    }
    for tok in line.split_whitespace() {
        let tok = tok.trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '(' | ')' | '[' | ']'));
        let Some(rest) = tok.strip_prefix('#') else {
            continue;
        };
        if rest.is_empty() || rest.starts_with('#') || rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if rest
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/'))
        {
            let tag = rest.to_lowercase();
            if !out.contains(&tag) {
                out.push(tag);
            }
        }
    }
}

pub fn extract_hashtags(line: &str) -> Vec<String> {
    let mut out = vec![];
    extract_hashtags_into(line, &mut out);
    out
}

fn pretty_stem(stem: &str) -> String {
    stem.to_string()
}

/// Folder names and note counts, with `"root"` first and the rest sorted by
/// descending count.
pub fn folders(docs: &[Doc]) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for d in docs {
        *counts.entry(d.folder.as_str()).or_insert(0) += 1;
    }
    let mut v: Vec<(String, usize)> = counts
        .into_iter()
        .map(|(k, c)| (k.to_string(), c))
        .collect();
    v.sort_by(|a, b| {
        (a.0 != "root")
            .cmp(&(b.0 != "root"))
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    v
}

/// Searches notes by title, path, headings, tags, and full body text.
pub fn search(
    docs: &[Doc],
    folder: Option<&str>,
    query: &str,
    now: f64,
    limit: usize,
) -> Vec<DocHit> {
    if limit == 0 || docs.is_empty() {
        return vec![];
    }
    let q = query.trim();
    if q.is_empty() {
        let mut hits = Vec::with_capacity(limit.min(docs.len()));
        let all_past = docs.iter().all(|d| d.mtime <= now);
        let sorted_desc = docs
            .windows(2)
            .all(|w| w[0].mtime.total_cmp(&w[1].mtime) != std::cmp::Ordering::Less);
        let can_break = all_past && sorted_desc;
        for (i, d) in docs.iter().enumerate() {
            if let Some(f) = folder
                && d.folder != f
            {
                continue;
            }
            let days = ((now - d.mtime) / 86_400.0).max(0.0);
            let fresh = 2.0 / (1.0 + days / 7.0);
            hits.push(DocHit {
                doc_idx: i,
                matched_line: d.headings.first().map(|h| h.line),
                matched_heading: d.headings.first().map(|h| h.text.clone()),
                matched_excerpt: if !d.snippet.is_empty() {
                    d.snippet.clone()
                } else {
                    d.headings
                        .first()
                        .map(|h| h.text.clone())
                        .unwrap_or_default()
                },
                score: fresh + d.mtime / 1e12,
            });
            if can_break && hits.len() >= limit {
                break;
            }
        }
        if !can_break {
            hits.sort_by(|a, b| b.score.total_cmp(&a.score));
            hits.truncate(limit);
        }
        return hits;
    }

    let words: Vec<String> = q
        .split_whitespace()
        .map(|w| w.trim_start_matches('#').to_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    let indices: Vec<usize> = match folder {
        Some(f) => docs
            .iter()
            .enumerate()
            .filter_map(|(i, d)| (d.folder == f).then_some(i))
            .collect(),
        None => (0..docs.len()).collect(),
    };
    if indices.is_empty() {
        return vec![];
    }

    let score_chunk = |chunk: &[usize], ranker: &mut crate::matcher::Ranker| {
        let mut out: Vec<(usize, f64, bool)> = Vec::new();
        let mut in_meta = Vec::with_capacity(words.len());
        let mut in_body = Vec::with_capacity(words.len());
        for &i in chunk {
            let d = &docs[i];
            let days = ((now - d.mtime) / 86_400.0).max(0.0);
            let fresh = 2.0 / (1.0 + days / 7.0);
            let meta_score = ranker.rate(&d.title, &d.meta_hay);

            in_meta.clear();
            in_meta.resize(words.len(), false);
            in_body.clear();
            in_body.resize(words.len(), false);
            let mut full_hay_hit = !words.is_empty();
            let mut any_in_body = false;
            if !words.is_empty() {
                let mut body_lower: Option<&str> = None;
                for (wi, w) in words.iter().enumerate() {
                    let ws = w.as_str();
                    if contains_lower(&d.title, ws) || contains_lower(&d.meta_hay, ws) {
                        in_meta[wi] = true;
                    }
                    let bl = body_lower.get_or_insert_with(|| d.body_lower());
                    if bl.contains(ws) {
                        in_body[wi] = true;
                        any_in_body = true;
                    }
                    if !in_meta[wi] && !in_body[wi] {
                        full_hay_hit = false;
                        if meta_score.is_none() {
                            break;
                        }
                    }
                }
            }
            if meta_score.is_none() && !full_hay_hit {
                continue;
            }
            let body_hits = if full_hay_hit && any_in_body {
                let bl = d.body_lower();
                let mut total = 0usize;
                for line in bl.lines() {
                    if words
                        .iter()
                        .enumerate()
                        .any(|(wi, w)| in_body[wi] && line.contains(w.as_str()))
                    {
                        total += 1;
                    }
                }
                total
            } else {
                0
            };
            // Capped, so a long log does not outrank the note named for the word.
            let body_bonus = (body_hits as f64 * 1.5).min(10.0);
            let score = match (meta_score, full_hay_hit) {
                (Some(ms), true) => ms * 10.0 + body_bonus + fresh + 2.0,
                (Some(ms), false) => ms * 10.0 + fresh,
                (None, true) => 4.0 + body_bonus + fresh,
                (None, false) => unreachable!(),
            };
            out.push((i, score, any_in_body));
        }
        out
    };

    let mut scored: Vec<(usize, f64, bool)> = if indices.len() >= 32 {
        let chunk_size = (indices.len() / 24).clamp(8, 32);
        let num_chunks = indices.len().div_ceil(chunk_size);
        let partials: Vec<Vec<(usize, f64, bool)>> = crate::pool::map_chunks(num_chunks, 5, |ci| {
            let start = ci * chunk_size;
            let end = (start + chunk_size).min(indices.len());
            crate::matcher::with_default_ranker(q, |r| score_chunk(&indices[start..end], r))
        });
        let cap: usize = partials.iter().map(Vec::len).sum();
        let mut merged = Vec::with_capacity(cap);
        for p in partials {
            merged.extend(p);
        }
        merged
    } else {
        crate::matcher::with_default_ranker(q, |r| score_chunk(&indices, r))
    };

    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    scored.truncate(limit);

    scored
        .into_iter()
        .map(|(i, score, any_in_body)| {
            let d = &docs[i];
            let (body_line, body_heading, body_excerpt) = if any_in_body {
                extract_best_body_line(d, &words)
            } else {
                (None, None, String::new())
            };
            let heading_match = d
                .headings
                .iter()
                .find(|h| words.iter().any(|w| contains_lower(&h.text, w)));
            let matched_line = heading_match.map(|h| h.line).or(body_line);
            let matched_heading = heading_match.map(|h| h.text.clone()).or(body_heading);
            let matched_excerpt = if !body_excerpt.is_empty() {
                body_excerpt
            } else if let Some(h) = heading_match {
                h.text.clone()
            } else {
                d.snippet.clone()
            };
            DocHit {
                doc_idx: i,
                matched_line,
                matched_heading,
                matched_excerpt,
                score,
            }
        })
        .collect()
}

#[inline]
fn eq_mask_le(w: u64, byte: u8, ascii_lower: bool) -> u64 {
    const LO_CASE: u64 = 0x2020_2020_2020_2020;
    const NO_MSB: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    const HI: u64 = 0x8080_8080_8080_8080;
    let normalized = if ascii_lower { w | LO_CASE } else { w };
    let diff = normalized ^ u64::from_ne_bytes([byte; 8]);
    let nz = (((diff & NO_MSB) + NO_MSB) | diff) & HI;
    !nz & HI
}

pub(crate) fn contains_lower(hay: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.is_ascii() {
        let nb = needle_lower.as_bytes();
        let hb = hay.as_bytes();
        let n = nb.len();
        if n > hb.len() {
            return false;
        }
        let first = nb[0];
        let first_lower = first.is_ascii_lowercase();
        let limit = hb.len() - n + 1;
        let mut start = 0usize;
        let mut non_ascii = 0u64;
        if n == 1 && hb.len() >= 8 {
            while start + 8 <= hb.len() {
                let w0 = u64::from_le_bytes(hb[start..start + 8].try_into().unwrap());
                non_ascii |= w0;
                if eq_mask_le(w0, first, first_lower) != 0 {
                    return true;
                }
                start += 8;
            }
        } else if n >= 2 && hb.len() >= n + 7 {
            let last = nb[n - 1];
            let last_lower = last.is_ascii_lowercase();
            let mid = &nb[1..n - 1];
            while start + 8 + (n - 1) <= hb.len() {
                let w0 = u64::from_le_bytes(hb[start..start + 8].try_into().unwrap());
                let w1 = u64::from_le_bytes(hb[start + n - 1..start + n + 7].try_into().unwrap());
                non_ascii |= w0 | w1;
                let mut hits =
                    eq_mask_le(w0, first, first_lower) & eq_mask_le(w1, last, last_lower);
                while hits != 0 {
                    let k = (hits.trailing_zeros() / 8) as usize;
                    let idx = start + k;
                    if mid.is_empty() || hb[idx + 1..idx + n - 1].eq_ignore_ascii_case(mid) {
                        return true;
                    }
                    hits &= hits - 1;
                }
                start += 8;
            }
        }
        let tail_check_start = start;
        let tail = &nb[1..];
        if first_lower {
            while start < limit {
                let Some(rel) = hb[start..limit].iter().position(|&b| (b | 0x20) == first) else {
                    break;
                };
                let idx = start + rel;
                if tail.is_empty() || hb[idx + 1..idx + n].eq_ignore_ascii_case(tail) {
                    return true;
                }
                start = idx + 1;
            }
        } else {
            while start < limit {
                let Some(rel) = crate::files::memchr_byte(first, &hb[start..limit]) else {
                    break;
                };
                let idx = start + rel;
                if tail.is_empty() || hb[idx + 1..idx + n].eq_ignore_ascii_case(tail) {
                    return true;
                }
                start = idx + 1;
            }
        }
        if (non_ascii & 0x8080_8080_8080_8080) == 0 && hb[tail_check_start..].is_ascii() {
            return false;
        }
    }
    hay.to_lowercase().contains(needle_lower)
}

fn extract_best_body_line(d: &Doc, words: &[String]) -> (Option<usize>, Option<String>, String) {
    if words.is_empty() {
        return (None, None, String::new());
    }
    let mut best: Option<(usize, usize, String)> = None;
    for (idx, (line, line_low)) in d.body.lines().zip(d.body_lower().lines()).enumerate() {
        let mut n = 0usize;
        for w in words {
            if line_low.contains(w.as_str()) {
                n += 1;
            }
        }
        if n > 0 {
            let trimmed = line.trim();
            if !trimmed.is_empty() && best.as_ref().is_none_or(|(_, bn, _)| n > *bn) {
                best = Some((idx + 1, n, crate::text::one_line(trimmed, 100)));
            }
        }
    }
    match best {
        Some((ln, _, ex)) => {
            let heading = d
                .headings
                .partition_point(|h| h.line <= ln)
                .checked_sub(1)
                .map(|hi| d.headings[hi].text.clone());
            (Some(ln), heading, ex)
        }
        None => (None, None, String::new()),
    }
}

/// Formats a note for pasting or sending to an agent.
pub fn format_for_agent(doc: &Doc, matched_line: Option<usize>, full: bool) -> String {
    format_body_for_agent(&doc.path, &doc.body, matched_line, full)
}

/// Formats raw note text from `path` for pasting or sending to an agent.
pub fn format_body_for_agent(
    path: &Path,
    body: &str,
    matched_line: Option<usize>,
    full: bool,
) -> String {
    let shown_path = paths::tilde(path);
    let mut header = format!("@{shown_path}");
    if let Some(ln) = matched_line {
        let _ = write!(header, ":{ln}");
    }
    let mut excerpt = String::new();
    if full || matched_line.is_none() {
        for (i, line) in body.lines().take(120).enumerate() {
            if i > 0 {
                excerpt.push('\n');
            }
            excerpt.push_str(line);
        }
        if let Some((idx, _)) = excerpt.char_indices().nth(6000) {
            excerpt.truncate(idx);
            excerpt.push_str("\n...");
        }
    } else {
        let target = matched_line.unwrap_or(1).saturating_sub(1);
        let start = target.saturating_sub(4);
        let count = (target + 16).saturating_sub(start);
        for (i, line) in body.lines().skip(start).take(count).enumerate() {
            if i > 0 {
                excerpt.push('\n');
            }
            excerpt.push_str(line);
        }
    }
    if excerpt.trim().is_empty() {
        header
    } else {
        format!("{header}\n\n{excerpt}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_and_filters_noise_dirs() {
        let root = std::env::temp_dir().join(format!("cc-docs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in [".git", ".obsidian", ".zk", "picture-disc", "digitalturbine"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join(".git/HEAD"), "ref: main").unwrap();
        std::fs::write(root.join(".obsidian/app.md"), "# Hidden").unwrap();
        std::fs::write(root.join(".zk/note.md"), "# Hidden").unwrap();
        std::fs::write(root.join("picture-disc/README.md"), "# Skip me").unwrap();
        std::fs::write(root.join("signet.md"), "1. Check KMS custody\n").unwrap();
        std::fs::write(
            root.join("digitalturbine/kraken.md"),
            "#digitalturbine #deploy\n\n# Kraken Rollout\n\nSteps here.\n",
        )
        .unwrap();
        let cfg = Notes {
            root: root.display().to_string(),
            ..Notes::default()
        };
        let docs = scan(&cfg);
        assert_eq!(docs.len(), 2, "{docs:#?}");
        let kraken = docs.iter().find(|d| d.stem == "kraken").unwrap();
        assert_eq!(kraken.title, "Kraken Rollout");
        assert_eq!(kraken.folder, "digitalturbine");
        assert_eq!(kraken.tags, vec!["digitalturbine", "deploy"]);
        let signet = docs.iter().find(|d| d.stem == "signet").unwrap();
        assert_eq!(signet.title, "signet");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn frontmatter_title_wins_and_body_search_returns_line() {
        let body = "---\ntitle: \"RFC 9421 Notes\"\ntags: [security, api]\n---\n\n# Ignored H1\n\n## KMS Plan\n\nRotate kid keys via sidecar.\n";
        let d = build_doc(
            PathBuf::from("/n/signet.md"),
            "signet.md".into(),
            body.into(),
            100.0,
            body.len() as u64,
        );
        assert_eq!(d.title, "RFC 9421 Notes");
        assert_eq!(d.tags, vec!["security", "api"]);
        assert_eq!(d.headings.len(), 2);
        let hits = search(std::slice::from_ref(&d), None, "sidecar", 100.0, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].matched_line, Some(10));
        assert_eq!(hits[0].matched_heading.as_deref(), Some("KMS Plan"));
        let agent = format_for_agent(&d, hits[0].matched_line, false);
        assert!(agent.starts_with("@/n/signet.md:10"));
        assert!(agent.contains("Rotate kid keys via sidecar."));
    }

    #[test]
    fn ignores_hashtag_lines_as_h1() {
        assert_eq!(parse_heading_line("#digitalturbine #deploy"), None);
        assert_eq!(
            parse_heading_line("## KMS Plan"),
            Some((2, "KMS Plan".into()))
        );
    }

    #[test]
    fn scan_incremental_invalidates_on_edit_and_rename() {
        let root = std::env::temp_dir().join(format!("cc-docs-inc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("note.md");
        std::fs::write(&file, "# Alpha\n\nfirst body\n").unwrap();
        let cfg = Notes {
            root: root.display().to_string(),
            ..Notes::default()
        };
        let first = scan_incremental(&cfg, &[]);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].title, "Alpha");

        let reused = scan_incremental(&cfg, &first);
        assert_eq!(reused[0].title, "Alpha");
        assert_eq!(reused[0].body, first[0].body);

        let tmp = root.join("note.tmp");
        std::fs::write(&tmp, "# Beta\n\nupdated body\n").unwrap();
        std::fs::rename(&tmp, &file).unwrap();
        let updated = scan_incremental(&cfg, &reused);
        assert_eq!(updated[0].title, "Beta");
        assert!(updated[0].body.contains("updated body"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nested_excludes_unicode_case_and_unsorted_empty_query() {
        let root = std::env::temp_dir().join(format!("cc-docs-edge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("clients/work/private")).unwrap();
        std::fs::create_dir_all(root.join("keep")).unwrap();
        std::fs::write(root.join("clients/work/private/a.md"), "# Secret\n").unwrap();
        std::fs::write(root.join("keep/b.md"), "# Public\n").unwrap();
        let cfg = Notes {
            root: root.display().to_string(),
            exclude: vec!["work/private".into()],
            ..Notes::default()
        };
        let docs = scan(&cfg);
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].stem, "b");
        let _ = std::fs::remove_dir_all(&root);

        assert!(contains_lower("ΟΔΟΣ", "οδος"));
        assert!(contains_lower("İstanbul", "i"));
        assert!(contains_lower("Kelvin", "k"));
        assert!(!contains_lower("plain", "missing"));

        // Exercise SWAR 2-byte anchor across all alignments and needle lengths.
        let needles = ["a", "ab", "0f", "deploy", "d_config_long_needle", "12"];
        for offset in 0..16 {
            for needle in needles {
                let mut hay = "d".repeat(offset);
                hay.push_str(&needle.to_ascii_uppercase());
                hay.push_str(&"0123456789abcdef".repeat(3));
                assert!(
                    contains_lower(&hay, needle),
                    "offset={offset} needle={needle:?}"
                );
                let miss = "z".repeat(offset) + &"0123456789abcdef".repeat(3);
                assert_eq!(
                    contains_lower(&miss, needle),
                    miss.contains(needle),
                    "mismatch offset={offset} needle={needle:?}"
                );
            }
        }
        let hex_miss = "d".repeat(40) + "0123456789abcdef0123456789abcdef";
        assert!(!contains_lower(&hex_miss, "deploy"));
        assert!(!contains_lower(&hex_miss, "dx"));
        assert!(contains_lower(&hex_miss, "de"));

        // Single-byte and long mixed UTF-8 needles (non-ASCII at start, middle, end).
        let long_pad = "z".repeat(80);
        assert!(contains_lower(&format!("İ{long_pad}"), "i"));
        assert!(contains_lower(&format!("{long_pad}K{long_pad}"), "k"));
        assert!(contains_lower(&format!("{long_pad}İstanbul"), "i"));
        assert!(!contains_lower(&format!("{long_pad}café"), "q"));
        assert!(contains_lower(&format!("{long_pad}X"), "x"));
        assert!(contains_lower(&format!("{long_pad}7"), "7"));
        assert!(!contains_lower(&format!("{long_pad}café"), "w"));
        assert!(contains_lower(&format!("{long_pad}ΟΔΟΣ"), "οδος"));

        let older = build_doc(
            PathBuf::from("/n/old.md"),
            "old.md".into(),
            "old".into(),
            10.0,
            3,
        );
        let newer = build_doc(
            PathBuf::from("/n/new.md"),
            "new.md".into(),
            "new".into(),
            50.0,
            3,
        );
        assert!(search(&[older.clone(), newer.clone()], None, "", 100.0, 0).is_empty());
        let hits = search(&[older, newer], None, "", 100.0, 1);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].doc_idx, 1);
    }
}
