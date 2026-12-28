//! Lightweight zero-dependency Markdown block parser for the native GTK4
//! preview pane (no WebKitGTK).

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        text: String,
        line: usize,
        hit: bool,
    },
    Paragraph {
        text: String,
        line: usize,
        hit: bool,
    },
    ListItem {
        marker: String,
        checked: Option<bool>,
        text: String,
        line: usize,
        hit: bool,
    },
    Code {
        lang: String,
        text: String,
        line: usize,
        hit: bool,
    },
    Quote {
        text: String,
        line: usize,
        hit: bool,
    },
    Table {
        rows: Vec<Vec<String>>,
        line: usize,
        hit: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    Plain(String),
    Bold(String),
    Code(String),
    Highlight(String),
}

use crate::docs::{contains_lower, parse_heading_slice};
use std::collections::VecDeque;

/// Parses `md` into structured blocks, optionally centering around
/// `focus_line` (1-based) so matched context is visible immediately.
pub fn parse(md: &str, query: &str, focus_line: Option<usize>, max_blocks: usize) -> Vec<Block> {
    if max_blocks == 0 {
        return vec![];
    }
    let words: Vec<String> = query
        .split_whitespace()
        .map(|w| w.trim_start_matches('#').to_lowercase())
        .filter(|w| w.len() >= 2)
        .collect();
    let matches = |text: &str| !words.is_empty() && words.iter().any(|w| contains_lower(text, w));

    let mut lines = md.lines().enumerate().peekable();
    // Skip leading YAML frontmatter only when a closing `---` exists.
    if lines.peek().is_some_and(|(_, l)| l.trim() == "---") {
        let mut scan = lines.clone();
        scan.next();
        if let Some((end_idx, _)) = scan.find(|(_, l)| l.trim() == "---") {
            while lines.peek().is_some_and(|(idx, _)| *idx <= end_idx) {
                lines.next();
            }
        }
    }

    let before = max_blocks / 3;
    let mut ring: VecDeque<Block> = VecDeque::with_capacity(max_blocks.min(32));
    let mut focus_seen = false;
    let mut after_focus = 0usize;

    while let Some((idx, raw)) = lines.next() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "---" {
            continue;
        }
        let block = if let Some(fence) = trimmed
            .strip_prefix("```")
            .or_else(|| trimmed.strip_prefix("~~~"))
        {
            let lang = fence.trim().to_string();
            let mut text = String::new();
            let mut first = true;
            for (_, fl) in lines.by_ref() {
                let t = fl.trim();
                if t.starts_with("```") || t.starts_with("~~~") {
                    break;
                }
                if !first {
                    text.push('\n');
                }
                first = false;
                text.push_str(fl);
            }
            let hit = matches(&text);
            Block::Code {
                lang,
                text,
                line: line_no,
                hit,
            }
        } else if let Some((level, text)) = parse_heading_slice(trimmed) {
            let hit = matches(text);
            Block::Heading {
                level,
                text: text.to_string(),
                line: line_no,
                hit,
            }
        } else if trimmed.starts_with('|') && trimmed.ends_with('|') {
            let mut rows = vec![];
            let mut push_row = |t: &str| {
                let cells: Vec<String> = t
                    .trim_matches('|')
                    .split('|')
                    .map(|c| c.trim().to_string())
                    .collect();
                let is_sep = cells
                    .iter()
                    .all(|c| !c.is_empty() && c.bytes().all(|ch| matches!(ch, b'-' | b':' | b' ')));
                if !is_sep {
                    rows.push(cells);
                }
            };
            push_row(trimmed);
            while let Some(&(_, next_raw)) = lines.peek() {
                let t = next_raw.trim();
                if !(t.starts_with('|') && t.ends_with('|')) {
                    break;
                }
                lines.next();
                push_row(t);
            }
            let hit = !words.is_empty()
                && rows
                    .iter()
                    .any(|r| r.iter().any(|c| words.iter().any(|w| contains_lower(c, w))));
            Block::Table {
                rows,
                line: line_no,
                hit,
            }
        } else if let Some(q) = trimmed.strip_prefix('>') {
            let text = q.trim();
            let hit = matches(text);
            Block::Quote {
                text: text.to_string(),
                line: line_no,
                hit,
            }
        } else if let Some((marker, checked, text)) = parse_list_item(trimmed) {
            let hit = matches(&text);
            Block::ListItem {
                marker,
                checked,
                text,
                line: line_no,
                hit,
            }
        } else {
            let mut text = trimmed.to_string();
            while let Some(&(_, next_raw)) = lines.peek() {
                let t = next_raw.trim();
                if t.is_empty()
                    || t == "---"
                    || t.starts_with("```")
                    || t.starts_with("~~~")
                    || t.starts_with('>')
                    || (t.starts_with('|') && t.ends_with('|'))
                    || parse_heading_slice(t).is_some()
                    || is_list_item(t)
                {
                    break;
                }
                lines.next();
                text.push(' ');
                text.push_str(t);
            }
            let hit = matches(&text);
            Block::Paragraph {
                text,
                line: line_no,
                hit,
            }
        };

        if let Some(fl) = focus_line {
            let after_limit = max_blocks.saturating_sub(before);
            if !focus_seen && block_line(&block) >= fl {
                focus_seen = true;
                after_focus = 0;
            }
            if focus_seen {
                after_focus += 1;
                if ring.len() < max_blocks {
                    ring.push_back(block);
                } else if after_focus <= after_limit {
                    ring.pop_front();
                    ring.push_back(block);
                }
                if after_focus >= after_limit && ring.len() == max_blocks {
                    break;
                }
            } else {
                if ring.len() == max_blocks {
                    ring.pop_front();
                }
                ring.push_back(block);
            }
        } else {
            ring.push_back(block);
            if ring.len() >= max_blocks {
                break;
            }
        }
    }

    ring.into_iter().collect()
}

pub fn block_line(b: &Block) -> usize {
    match b {
        Block::Heading { line, .. }
        | Block::Paragraph { line, .. }
        | Block::ListItem { line, .. }
        | Block::Code { line, .. }
        | Block::Quote { line, .. }
        | Block::Table { line, .. } => *line,
    }
}

fn is_list_item(trimmed: &str) -> bool {
    if trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ") {
        return true;
    }
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && trimmed[digits..].starts_with(". ")
}

fn parse_list_item(trimmed: &str) -> Option<(String, Option<bool>, String)> {
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
    {
        if let Some(t) = rest.strip_prefix("[ ] ") {
            return Some(("☐".into(), Some(false), t.trim().to_string()));
        }
        if let Some(t) = rest
            .strip_prefix("[x] ")
            .or_else(|| rest.strip_prefix("[X] "))
        {
            return Some(("☑".into(), Some(true), t.trim().to_string()));
        }
        return Some(("•".into(), None, rest.trim().to_string()));
    }
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0
        && let Some(rest) = trimmed[digits..].strip_prefix(". ")
    {
        return Some((
            format!("{}.", &trimmed[..digits]),
            None,
            rest.trim().to_string(),
        ));
    }
    None
}

/// Parses query words for [`inline_spans_with_words`].
pub fn query_words(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(|w| w.trim_start_matches('#').to_lowercase())
        .filter(|w| w.len() >= 2)
        .collect()
}

/// Splits inline markdown (`**bold**`, `` `code` ``) and query matches into
/// typed spans so GTK can escape text safely into Pango markup.
pub fn inline_spans(text: &str, query: &str) -> Vec<Span> {
    if query.trim().is_empty() {
        return inline_spans_with_words(text, &[]);
    }
    let words = query_words(query);
    inline_spans_with_words(text, &words)
}

/// Like [`inline_spans`], reusing pre-parsed `words` from [`query_words`].
pub fn inline_spans_with_words(text: &str, words: &[String]) -> Vec<Span> {
    let bytes = text.as_bytes();
    let has_markup = bytes.iter().any(|&b| b == b'`' || b == b'*');
    if !has_markup {
        if words.is_empty() {
            return if text.is_empty() {
                vec![]
            } else {
                vec![Span::Plain(text.to_string())]
            };
        }
        let mut out = vec![];
        split_highlights(text, words, &mut out);
        return out;
    }

    let mut raw = vec![];
    let mut i = 0usize;
    let mut plain_start = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`'
            && let Some(rel) = bytes[i + 1..].iter().position(|&b| b == b'`')
        {
            if i > plain_start {
                raw.push(Span::Plain(text[plain_start..i].to_string()));
            }
            let end = i + 1 + rel;
            raw.push(Span::Code(text[i + 1..end].to_string()));
            i = end + 1;
            plain_start = i;
            continue;
        }
        if bytes[i] == b'*'
            && bytes.get(i + 1) == Some(&b'*')
            && let Some(end) = (i + 2..bytes.len().saturating_sub(1))
                .find(|&j| bytes[j] == b'*' && bytes[j + 1] == b'*')
        {
            if i > plain_start {
                raw.push(Span::Plain(text[plain_start..i].to_string()));
            }
            raw.push(Span::Bold(text[i + 2..end].to_string()));
            i = end + 2;
            plain_start = i;
            continue;
        }
        i += 1;
    }
    if plain_start < bytes.len() {
        raw.push(Span::Plain(text[plain_start..].to_string()));
    }
    if words.is_empty() {
        return raw;
    }
    let mut out = vec![];
    for span in raw {
        match span {
            Span::Plain(s) => split_highlights(&s, words, &mut out),
            other => out.push(other),
        }
    }
    out
}

fn find_ci_span_ascii(text: &str, needle_lower: &str) -> Option<(usize, usize)> {
    if needle_lower.is_empty() {
        return None;
    }
    let hb = text.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.len() > hb.len() {
        return None;
    }
    let first = nb[0];
    let tail = &nb[1..];
    let end = hb.len() - nb.len();
    if first.is_ascii_lowercase() {
        for i in 0..=end {
            if (hb[i] | 0x20) == first && hb[i + 1..i + nb.len()].eq_ignore_ascii_case(tail) {
                return Some((i, nb.len()));
            }
        }
    } else {
        for i in 0..=end {
            if hb[i] == first && hb[i + 1..i + nb.len()].eq_ignore_ascii_case(tail) {
                return Some((i, nb.len()));
            }
        }
    }
    None
}

fn split_highlights(text: &str, words: &[String], out: &mut Vec<Span>) {
    if text.is_ascii() && words.iter().all(|w| w.is_ascii()) {
        let mut pos = 0;
        while pos < text.len() {
            let slice = &text[pos..];
            let mut best: Option<(usize, usize)> = None;
            for w in words {
                if let Some((rel, len)) = find_ci_span_ascii(slice, w.as_str()) {
                    let abs = pos + rel;
                    if best.is_none_or(|(ba, bl)| abs < ba || (abs == ba && len > bl)) {
                        best = Some((abs, len));
                    }
                }
            }
            let Some((start, len)) = best else {
                out.push(Span::Plain(slice.to_string()));
                break;
            };
            if start > pos {
                out.push(Span::Plain(text[pos..start].to_string()));
            }
            out.push(Span::Highlight(text[start..start + len].to_string()));
            pos = start + len;
        }
        return;
    }
    // Build the lowercased text and byte-offset map once so multi-hit non-ASCII
    // highlighting stays linear in the input length.
    let mut lower = String::with_capacity(text.len());
    let mut starts = Vec::with_capacity(text.len());
    let mut ends = Vec::with_capacity(text.len());
    for (byte_idx, c) in text.char_indices() {
        let char_end = byte_idx + c.len_utf8();
        for lc in c.to_lowercase() {
            for _ in 0..lc.len_utf8() {
                starts.push(byte_idx);
                ends.push(char_end);
            }
            lower.push(lc);
        }
    }
    let mut orig_pos = 0usize;
    let mut lower_pos = 0usize;
    while lower_pos < lower.len() {
        let slice = &lower[lower_pos..];
        let mut best: Option<(usize, usize)> = None;
        for w in words {
            if w.is_empty() {
                continue;
            }
            if let Some(rel) = slice.find(w.as_str()) {
                let abs_l = lower_pos + rel;
                let len_l = w.len();
                if best.is_none_or(|(ba, bl)| abs_l < ba || (abs_l == ba && len_l > bl)) {
                    best = Some((abs_l, len_l));
                }
            }
        }
        let Some((abs_l, len_l)) = best else {
            break;
        };
        let orig_start = starts[abs_l];
        let orig_end = ends[abs_l + len_l - 1];
        if orig_start > orig_pos {
            out.push(Span::Plain(text[orig_pos..orig_start].to_string()));
        }
        out.push(Span::Highlight(text[orig_start..orig_end].to_string()));
        orig_pos = orig_end;
        lower_pos = abs_l + len_l;
        while lower_pos < starts.len() && starts[lower_pos] < orig_end {
            lower_pos += 1;
        }
    }
    if orig_pos < text.len() {
        out.push(Span::Plain(text[orig_pos..].to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blocks_and_frontmatter() {
        let md = "---\ntitle: X\n---\n\n# Heading\n\n- [ ] Check KMS\n1. Step one\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n```rust\nlet x = 1;\n```\n";
        let b = parse(md, "kms", None, 20);
        assert!(matches!(&b[0], Block::Heading { level: 1, text, .. } if text == "Heading"));
        assert!(matches!(
            &b[1],
            Block::ListItem {
                checked: Some(false),
                hit: true,
                ..
            }
        ));
        assert!(matches!(&b[2], Block::ListItem { marker, checked: None, .. } if marker == "1."));
        assert!(matches!(&b[3], Block::Table { rows, .. } if rows.len() == 2));
        assert!(matches!(&b[4], Block::Code { lang, .. } if lang == "rust"));
    }

    #[test]
    fn splits_inline_code_bold_and_highlights() {
        let s = inline_spans("Check **KMS** with `kid` key", "kms");
        assert_eq!(
            s,
            vec![
                Span::Plain("Check ".into()),
                Span::Bold("KMS".into()),
                Span::Plain(" with ".into()),
                Span::Code("kid".into()),
                Span::Plain(" key".into()),
            ]
        );
        let h = inline_spans("Rotate KMS keys now", "kms");
        assert!(h.contains(&Span::Highlight("KMS".into())));
    }

    #[test]
    fn focus_window_and_unicode_highlights() {
        let mut md = String::new();
        for i in 1..=30 {
            md.push_str(&format!("# Heading {i}\n\nParagraph {i}.\n\n"));
        }
        let mid = parse(&md, "", Some(41), 6);
        assert_eq!(mid.len(), 6);
        assert!(mid.iter().any(|b| block_line(b) == 41));

        let tail = parse(&md, "", Some(119), 6);
        assert_eq!(tail.len(), 6);
        assert!(
            tail.iter()
                .any(|b| block_line(b) == 117 || block_line(b) == 119)
        );

        // Turkish dotted I expands in UTF-8 byte length under to_lowercase().
        let spans = inline_spans("İstanbul café note", "cafe");
        assert_eq!(spans, vec![Span::Plain("İstanbul café note".into())]);
        let spans_u = inline_spans("İstanbul café note", "café");
        assert!(
            spans_u.contains(&Span::Highlight("café".into())),
            "{spans_u:?}"
        );
        let multi = inline_spans("Café café CAFÉ", "café");
        assert_eq!(
            multi
                .iter()
                .filter(|s| matches!(s, Span::Highlight(_)))
                .count(),
            3,
            "{multi:?}"
        );
    }
}
