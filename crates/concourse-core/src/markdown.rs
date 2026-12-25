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

/// Parses `md` into structured blocks, optionally centering around
/// `focus_line` (1-based) so matched context is visible immediately.
pub fn parse(md: &str, query: &str, focus_line: Option<usize>, max_blocks: usize) -> Vec<Block> {
    let words: Vec<String> = query
        .split_whitespace()
        .map(|w| w.trim_start_matches('#').to_lowercase())
        .filter(|w| w.len() >= 2)
        .collect();
    let matches = |text: &str| {
        let lower = text.to_lowercase();
        !words.is_empty() && words.iter().any(|w| lower.contains(w.as_str()))
    };

    let all_lines: Vec<&str> = md.lines().collect();
    let mut i = 0;
    // Skip leading YAML frontmatter.
    if all_lines.first().is_some_and(|l| l.trim() == "---")
        && let Some(end) = all_lines.iter().skip(1).position(|l| l.trim() == "---")
    {
        i = end + 2;
    }

    let mut blocks = vec![];
    while i < all_lines.len() {
        let line_no = i + 1;
        let trimmed = all_lines[i].trim();
        if trimmed.is_empty() || trimmed == "---" {
            i += 1;
            continue;
        }
        if let Some(fence) = trimmed
            .strip_prefix("```")
            .or_else(|| trimmed.strip_prefix("~~~"))
        {
            let lang = fence.trim().to_string();
            let mut body = vec![];
            i += 1;
            while i < all_lines.len() {
                let t = all_lines[i].trim();
                if t.starts_with("```") || t.starts_with("~~~") {
                    i += 1;
                    break;
                }
                body.push(all_lines[i]);
                i += 1;
            }
            let text = body.join("\n");
            let hit = matches(&text);
            blocks.push(Block::Code {
                lang,
                text,
                line: line_no,
                hit,
            });
            continue;
        }
        if let Some((level, text)) = crate::docs::parse_heading_line(trimmed) {
            let hit = matches(&text);
            blocks.push(Block::Heading {
                level,
                text,
                line: line_no,
                hit,
            });
            i += 1;
            continue;
        }
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            let mut rows = vec![];
            while i < all_lines.len() {
                let t = all_lines[i].trim();
                if !(t.starts_with('|') && t.ends_with('|')) {
                    break;
                }
                let cells: Vec<String> = t
                    .trim_matches('|')
                    .split('|')
                    .map(|c| c.trim().to_string())
                    .collect();
                let is_sep = cells
                    .iter()
                    .all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' ')));
                if !is_sep {
                    rows.push(cells);
                }
                i += 1;
            }
            let flat = rows
                .iter()
                .flat_map(|r| r.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ");
            let hit = matches(&flat);
            blocks.push(Block::Table {
                rows,
                line: line_no,
                hit,
            });
            continue;
        }
        if let Some(q) = trimmed.strip_prefix('>') {
            let text = q.trim().to_string();
            let hit = matches(&text);
            blocks.push(Block::Quote {
                text,
                line: line_no,
                hit,
            });
            i += 1;
            continue;
        }
        if let Some((marker, checked, text)) = parse_list_item(trimmed) {
            let hit = matches(&text);
            blocks.push(Block::ListItem {
                marker,
                checked,
                text,
                line: line_no,
                hit,
            });
            i += 1;
            continue;
        }
        let mut para = vec![trimmed];
        i += 1;
        while i < all_lines.len() {
            let t = all_lines[i].trim();
            if t.is_empty()
                || t == "---"
                || t.starts_with("```")
                || t.starts_with("~~~")
                || t.starts_with('>')
                || (t.starts_with('|') && t.ends_with('|'))
                || crate::docs::parse_heading_line(t).is_some()
                || parse_list_item(t).is_some()
            {
                break;
            }
            para.push(t);
            i += 1;
        }
        let text = para.join(" ");
        let hit = matches(&text);
        blocks.push(Block::Paragraph {
            text,
            line: line_no,
            hit,
        });
    }

    if blocks.len() <= max_blocks {
        return blocks;
    }
    if let Some(fl) = focus_line {
        let pos = blocks
            .iter()
            .position(|b| block_line(b) >= fl)
            .unwrap_or(blocks.len().saturating_sub(1));
        let before = max_blocks / 3;
        let start = pos.saturating_sub(before).min(blocks.len() - max_blocks);
        blocks[start..start + max_blocks].to_vec()
    } else {
        blocks.truncate(max_blocks);
        blocks
    }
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

/// Splits inline markdown (`**bold**`, `` `code` ``) and query matches into
/// typed spans so GTK can escape text safely into Pango markup.
pub fn inline_spans(text: &str, query: &str) -> Vec<Span> {
    let words: Vec<String> = query
        .split_whitespace()
        .map(|w| w.trim_start_matches('#').to_lowercase())
        .filter(|w| w.len() >= 2)
        .collect();
    let mut raw = vec![];
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut buf = String::new();
    while i < chars.len() {
        if chars[i] == '`'
            && let Some(end) = chars[i + 1..].iter().position(|&c| c == '`')
        {
            if !buf.is_empty() {
                raw.push(Span::Plain(std::mem::take(&mut buf)));
            }
            let code: String = chars[i + 1..i + 1 + end].iter().collect();
            raw.push(Span::Code(code));
            i += end + 2;
            continue;
        }
        if chars[i] == '*'
            && chars.get(i + 1) == Some(&'*')
            && let Some(end) = (i + 2..chars.len().saturating_sub(1))
                .find(|&j| chars[j] == '*' && chars[j + 1] == '*')
        {
            if !buf.is_empty() {
                raw.push(Span::Plain(std::mem::take(&mut buf)));
            }
            let bold: String = chars[i + 2..end].iter().collect();
            raw.push(Span::Bold(bold));
            i = end + 2;
            continue;
        }
        buf.push(chars[i]);
        i += 1;
    }
    if !buf.is_empty() {
        raw.push(Span::Plain(buf));
    }
    if words.is_empty() {
        return raw;
    }
    let mut out = vec![];
    for span in raw {
        match span {
            Span::Plain(s) => split_highlights(&s, &words, &mut out),
            other => out.push(other),
        }
    }
    out
}

fn split_highlights(text: &str, words: &[String], out: &mut Vec<Span>) {
    let lower = text.to_lowercase();
    let mut pos = 0;
    while pos < text.len() {
        let mut best: Option<(usize, usize)> = None;
        for w in words {
            if let Some(rel) = lower[pos..].find(w.as_str()) {
                let abs = pos + rel;
                // Ensure UTF-8 safety on case-folded match lengths.
                if text.is_char_boundary(abs)
                    && text.is_char_boundary(abs + w.len())
                    && best.is_none_or(|(ba, bl)| abs < ba || (abs == ba && w.len() > bl))
                {
                    best = Some((abs, w.len()));
                }
            }
        }
        let Some((start, len)) = best else {
            out.push(Span::Plain(text[pos..].to_string()));
            break;
        };
        if start > pos {
            out.push(Span::Plain(text[pos..start].to_string()));
        }
        out.push(Span::Highlight(text[start..start + len].to_string()));
        pos = start + len;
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
}
