//! Markdown notes index for `~/Sites/notes`: pure directory walk and search
//! inside the ephemeral board process, so the always-running daemon stays at
//! zero extra RSS.

use crate::config::Notes;
use crate::matcher::Ranker;
use crate::paths;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
    let root = paths::expand(&cfg.root);
    if !root.is_dir() {
        return vec![];
    }
    let mut out = vec![];
    walk(&root, &root, cfg, &mut out);
    out.sort_by(|a, b| b.mtime.total_cmp(&a.mtime).then_with(|| a.rel.cmp(&b.rel)));
    out
}

fn excluded(name: &str, rel: &str, list: &[String]) -> bool {
    if name.starts_with('.') {
        return true;
    }
    list.iter().any(|x| {
        let x = x.trim().trim_matches('/');
        !x.is_empty()
            && (name == x
                || rel == x
                || rel.starts_with(&format!("{x}/"))
                || rel.contains(&format!("/{x}/")))
    })
}

fn walk(root: &Path, dir: &Path, cfg: &Notes, out: &mut Vec<Doc>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        let rel = path
            .strip_prefix(root)
            .ok()
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|| name.clone());
        if excluded(&name, &rel, &cfg.exclude) {
            continue;
        }
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if ft.is_dir() {
            walk(root, &path, cfg, out);
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !cfg.extensions.iter().any(|e| e.eq_ignore_ascii_case(&ext)) {
            continue;
        }
        let Ok(meta) = ent.metadata() else {
            continue;
        };
        if meta.len() > MAX_NOTE_BYTES {
            continue;
        }
        let Ok(bytes_raw) = std::fs::read(&path) else {
            continue;
        };
        if bytes_raw.contains(&0) {
            continue;
        }
        let Ok(body) = String::from_utf8(bytes_raw) else {
            continue;
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0.0, |d| d.as_secs_f64());
        out.push(build_doc(path, rel, body, mtime, meta.len()));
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
    let mut headings = vec![];
    let mut tags = fm_tags;
    let mut first_h1: Option<String> = None;
    let mut snippet = String::new();
    let mut in_fence = false;

    for (idx, raw) in body.lines().enumerate() {
        let line_no = idx + 1;
        if line_no <= start_line {
            continue;
        }
        let trimmed = raw.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some((lvl, text)) = parse_heading_line(trimmed) {
            if lvl == 1 && first_h1.is_none() {
                first_h1 = Some(text.clone());
            }
            headings.push(Heading {
                level: lvl,
                text,
                line: line_no,
            });
            continue;
        }
        for tag in extract_hashtags(trimmed) {
            if !tags.contains(&tag) {
                tags.push(tag);
            }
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
    let words = body.split_whitespace().count();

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

/// Parses a Markdown ATX heading (`# Title`), ignoring `#hashtag` lines.
pub fn parse_heading_line(trimmed: &str) -> Option<(u8, String)> {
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
    Some((hashes as u8, text.to_string()))
}

fn is_tag_only(trimmed: &str) -> bool {
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    !parts.is_empty()
        && parts
            .iter()
            .all(|p| p.starts_with('#') && p.len() > 1 && !p.starts_with("##"))
}

pub fn extract_hashtags(line: &str) -> Vec<String> {
    let mut out = vec![];
    for tok in line.split_whitespace() {
        let tok = tok.trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '(' | ')' | '[' | ']'));
        let Some(rest) = tok.strip_prefix('#') else {
            continue;
        };
        if rest.is_empty() || rest.starts_with('#') || rest.chars().all(|c| c.is_ascii_digit()) {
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
    out
}

fn pretty_stem(stem: &str) -> String {
    stem.to_string()
}

/// Folder names and note counts, with `"root"` first and the rest sorted by
/// descending count.
pub fn folders(docs: &[Doc]) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for d in docs {
        *counts.entry(d.folder.clone()).or_insert(0) += 1;
    }
    let mut v: Vec<(String, usize)> = counts.into_iter().collect();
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
    let q = query.trim();
    let words: Vec<String> = q
        .split_whitespace()
        .map(|w| w.trim_start_matches('#').to_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    let mut ranker = Ranker::new(q);
    let mut hits = vec![];

    for (i, d) in docs.iter().enumerate() {
        if let Some(f) = folder
            && d.folder != f
        {
            continue;
        }
        let days = ((now - d.mtime) / 86400.0).max(0.0);
        let fresh = 2.0 / (1.0 + days / 7.0);

        if q.is_empty() {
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
            continue;
        }

        let heading_hay = d
            .headings
            .iter()
            .map(|h| h.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let tag_hay = d.tags.join(" ");
        let meta_hay = format!("{} {} {}", d.rel, heading_hay, tag_hay);
        let meta_score = ranker.rate(&d.title, &meta_hay);

        // Full-body word match: every word appears in title/meta/body.
        let full_hay_hit = !words.is_empty()
            && words.iter().all(|w| {
                contains_lower(&d.title, w)
                    || contains_lower(&meta_hay, w)
                    || contains_lower(&d.body, w)
            });

        if meta_score.is_none() && !full_hay_hit {
            continue;
        }

        let (body_line, body_heading, body_excerpt, body_hits) =
            if words.iter().any(|w| contains_lower(&d.body, w)) {
                find_body_match(d, &words)
            } else {
                (None, None, String::new(), 0)
            };

        let score = match (meta_score, full_hay_hit) {
            (Some(ms), true) => ms * 10.0 + body_hits as f64 * 1.5 + fresh + 2.0,
            (Some(ms), false) => ms * 10.0 + fresh,
            (None, true) => 4.0 + body_hits as f64 * 1.5 + fresh,
            (None, false) => unreachable!(),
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

        hits.push(DocHit {
            doc_idx: i,
            matched_line,
            matched_heading,
            matched_excerpt,
            score,
        });
    }

    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    hits.truncate(limit);
    hits
}

fn contains_lower(hay: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.is_ascii() {
        let nb = needle_lower.as_bytes();
        let hb = hay.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        let first = nb[0];
        return hb
            .windows(nb.len())
            .any(|w| w[0].to_ascii_lowercase() == first && w[1..].eq_ignore_ascii_case(&nb[1..]));
    }
    hay.to_lowercase().contains(needle_lower)
}

fn find_body_match(d: &Doc, words: &[String]) -> (Option<usize>, Option<String>, String, usize) {
    if words.is_empty() {
        return (None, None, String::new(), 0);
    }
    let mut best: Option<(usize, usize, String)> = None;
    let mut total_lines = 0usize;
    for (idx, line) in d.body.lines().enumerate() {
        let n = words
            .iter()
            .filter(|w| contains_lower(line, w.as_str()))
            .count();
        if n > 0 {
            total_lines += 1;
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
                .iter()
                .rev()
                .find(|h| h.line <= ln)
                .map(|h| h.text.clone());
            (Some(ln), heading, ex, total_lines)
        }
        None => (None, None, String::new(), 0),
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
        header.push_str(&format!(":{ln}"));
    }
    let excerpt = if full || matched_line.is_none() {
        let mut s: String = body.lines().take(120).collect::<Vec<_>>().join("\n");
        if s.chars().count() > 6000 {
            s = s.chars().take(6000).collect();
            s.push_str("\n...");
        }
        s
    } else {
        let lines: Vec<&str> = body.lines().collect();
        let target = matched_line.unwrap_or(1).saturating_sub(1);
        let start = target.saturating_sub(4);
        let end = (target + 16).min(lines.len());
        lines[start..end].join("\n")
    };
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
}
