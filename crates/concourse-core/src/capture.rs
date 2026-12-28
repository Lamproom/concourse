//! Quick-capture and append engine for `~/Sites/notes` (`++` / `;+`):
//! parses `@note[#heading] text`, `/folder/slug text`, or plain text (into
//! `inbox.md` under today's `## YYYY-MM-DD` heading), and writes atomically.

use crate::config::Notes;
use crate::docs::{self, Doc};
use crate::paths;
use crate::time;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct CapturePlan {
    pub target: PathBuf,
    pub rel: String,
    pub heading: Option<String>,
    pub body: String,
    pub tags: Vec<String>,
    pub create: bool,
    pub formatted_line: String,
    /// 1-based line number where the new line lands.
    pub insert_line: usize,
    /// Existing lines immediately before the insertion point: (line_no, text).
    pub context_before: Vec<(usize, String)>,
    /// Heading that will be created at EOF if missing.
    pub adds_heading: Option<String>,
}

/// Parses capture input (without the leading `++` / `;+`) against `docs`.
pub fn parse(input: &str, docs: &[Doc], cfg: &Notes, now: f64) -> Option<CapturePlan> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let root = paths::expand(&cfg.root);
    let (clock, today) = time::clock_and_iso_date(now);

    if let Some(rest) = trimmed.strip_prefix('/') {
        let (slug_raw, body) = split_target_body(rest);
        let slug = sanitize_rel_slug(slug_raw)?;
        let rel = if slug.ends_with(".md") {
            slug
        } else {
            format!("{slug}.md")
        };
        let target = root.join(&rel);
        let title = Path::new(&rel)
            .file_stem()
            .map(|s| title_from_slug(&s.to_string_lossy()))
            .unwrap_or_else(|| "Note".into());
        let text = body.to_string();
        let tags = docs::extract_hashtags(&text);
        let existing = docs
            .iter()
            .find(|d| d.path == target)
            .map(|d| d.body.as_str());
        if existing.is_some() || target.exists() {
            let line = format!("- {clock} {text}").trim_end().to_string();
            return Some(plan_append(target, rel, None, text, tags, line, existing));
        }
        let body_text = if text.is_empty() {
            format!("# {title}\n")
        } else {
            format!("# {title}\n\n{text}\n")
        };
        return Some(CapturePlan {
            target,
            rel,
            heading: None,
            body: text,
            tags,
            create: true,
            formatted_line: body_text,
            insert_line: 3,
            context_before: vec![(1, format!("# {title}")), (2, String::new())],
            adds_heading: Some(format!("# {title}")),
        });
    }

    if let Some(rest) = trimmed.strip_prefix('@') {
        let (spec, body) = split_target_body(rest);
        if spec.is_empty() {
            return None;
        }
        let (note_q, heading) = match spec.split_once('#') {
            Some((n, h)) => (
                n.trim(),
                (!h.trim().is_empty()).then(|| h.trim().to_string()),
            ),
            None => (spec.trim(), None),
        };
        let doc = resolve_doc(note_q, docs)?;
        let text = body.trim().to_string();
        let tags = docs::extract_hashtags(&text);
        let line = format!("- {clock} {text}").trim_end().to_string();
        return Some(plan_append(
            doc.path.clone(),
            doc.rel.clone(),
            heading,
            text,
            tags,
            line,
            Some(&doc.body),
        ));
    }

    // Default: inbox.md under today's date heading.
    let rel = cfg.inbox.clone();
    let target = root.join(&rel);
    let text = trimmed.to_string();
    let tags = docs::extract_hashtags(&text);
    let line = format!("- {clock} {text}");
    let existing = docs
        .iter()
        .find(|d| d.path == target)
        .map(|d| d.body.as_str());
    Some(plan_append(
        target,
        rel,
        Some(today),
        text,
        tags,
        line,
        existing,
    ))
}

fn split_target_body(s: &str) -> (&str, &str) {
    match s.find(char::is_whitespace) {
        Some(i) => (s[..i].trim(), s[i..].trim()),
        None => (s.trim(), ""),
    }
}

fn sanitize_rel_slug(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw
        .split('/')
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

fn title_from_slug(slug: &str) -> String {
    slug.split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(crate::rows::capitalize)
        .collect::<Vec<_>>()
        .join(" ")
}

fn eq_lower(a: &str, b_lower: &str) -> bool {
    if a.is_ascii() && b_lower.is_ascii() {
        a.eq_ignore_ascii_case(b_lower)
    } else {
        a.to_lowercase() == b_lower
    }
}

fn starts_with_lower(a: &str, b_lower: &str) -> bool {
    if a.is_ascii() && b_lower.is_ascii() {
        a.len() >= b_lower.len()
            && a.as_bytes()[..b_lower.len()].eq_ignore_ascii_case(b_lower.as_bytes())
    } else {
        a.to_lowercase().starts_with(b_lower)
    }
}

fn resolve_doc<'a>(q: &str, docs: &'a [Doc]) -> Option<&'a Doc> {
    let ql = q.to_lowercase();
    let mut tier2: Option<&'a Doc> = None;
    let mut tier3: Option<&'a Doc> = None;
    for d in docs {
        if eq_lower(&d.stem, &ql) || eq_lower(&d.rel, &ql) {
            return Some(d);
        }
        if tier2.is_none() && (starts_with_lower(&d.stem, &ql) || eq_lower(&d.title, &ql)) {
            tier2 = Some(d);
        } else if tier2.is_none()
            && tier3.is_none()
            && (docs::contains_lower(&d.rel, &ql) || docs::contains_lower(&d.title, &ql))
        {
            tier3 = Some(d);
        }
    }
    tier2.or(tier3)
}

/// Computes preview metadata for appending `formatted_line` to `target`,
/// reusing `existing` when already loaded in memory.
pub fn plan_append(
    target: PathBuf,
    rel: String,
    heading: Option<String>,
    body: String,
    tags: Vec<String>,
    formatted_line: String,
    existing: Option<&str>,
) -> CapturePlan {
    let owned;
    let text = match existing {
        Some(s) => s,
        None => {
            owned = std::fs::read_to_string(&target).unwrap_or_default();
            &owned
        }
    };
    let (insert_line, context_before, adds_heading) =
        if heading.as_deref().map(str::trim).is_none_or(str::is_empty) {
            let mut count = 0usize;
            let mut tail = [""; 3];
            for line in text.lines() {
                tail[count % 3] = line;
                count += 1;
            }
            let keep = count.min(3);
            let start = count - keep;
            let mut ctx = Vec::with_capacity(keep);
            for offset in 0..keep {
                let idx = start + offset;
                ctx.push((idx + 1, tail[idx % 3].to_string()));
            }
            (count + 1, ctx, None)
        } else {
            let lines: Vec<&str> = text.lines().collect();
            let (insert_at, adds_heading) = placement(&lines, heading.as_deref());
            let start = insert_at.saturating_sub(3);
            let context_before = lines[start..insert_at]
                .iter()
                .enumerate()
                .map(|(i, l)| (start + i + 1, (*l).to_string()))
                .collect();
            let insert_line = insert_at + 1 + usize::from(adds_heading.is_some());
            (insert_line, context_before, adds_heading)
        };
    CapturePlan {
        target,
        rel,
        heading,
        body,
        tags,
        create: false,
        formatted_line,
        insert_line,
        context_before,
        adds_heading,
    }
}

/// Returns `(0-based insertion index, optional new heading to emit)`.
fn placement(lines: &[&str], heading: Option<&str>) -> (usize, Option<String>) {
    let Some(h) = heading.map(str::trim).filter(|s| !s.is_empty()) else {
        return (lines.len(), None);
    };
    let hl = h.to_lowercase();
    for (idx, line) in lines.iter().enumerate() {
        let Some((lvl, text)) = docs::parse_heading_slice(line.trim()) else {
            continue;
        };
        if docs::contains_lower(text, &hl) {
            // Insert right before the next heading of equal or higher level.
            let mut end = lines.len();
            for (j, next) in lines.iter().enumerate().skip(idx + 1) {
                if let Some((nlvl, _)) = docs::parse_heading_slice(next.trim())
                    && nlvl <= lvl
                {
                    end = j;
                    break;
                }
            }
            while end > idx + 1 && lines[end - 1].trim().is_empty() {
                end -= 1;
            }
            return (end, None);
        }
    }
    (lines.len(), Some(format!("## {h}")))
}

/// Finds up to `limit` existing notes related to `body` (excluding `exclude`).
pub fn related_docs(body: &str, exclude: &Path, docs: &[Doc], limit: usize) -> Vec<usize> {
    let words: Vec<String> = body
        .split_whitespace()
        .map(|w| w.trim_start_matches('#').to_lowercase())
        .filter(|w| w.len() >= 4)
        .collect();
    if words.is_empty() {
        return vec![];
    }
    let mut scored: Vec<(usize, usize)> = docs
        .iter()
        .enumerate()
        .filter(|(_, d)| d.path != exclude)
        .filter_map(|(i, d)| {
            let mut score = 0usize;
            for w in &words {
                if docs::contains_lower(&d.title, w.as_str()) {
                    score += 3;
                }
                if d.tags.iter().any(|t| docs::contains_lower(t, w.as_str())) {
                    score += 2;
                }
                if docs::contains_lower(&d.rel, w.as_str()) {
                    score += 1;
                }
            }
            (score > 0).then_some((i, score))
        })
        .collect();
    let cmp = |a: &(usize, usize), b: &(usize, usize)| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0));
    if limit < scored.len() {
        scored.select_nth_unstable_by(limit, cmp);
        scored.truncate(limit);
    }
    scored.sort_unstable_by(cmp);
    scored.into_iter().map(|(i, _)| i).collect()
}

/// Applies a capture atomically (`tmp` + rename). Returns the 1-based line
/// number written.
pub fn apply(
    target: &Path,
    heading: Option<&str>,
    formatted_line: &str,
    create: bool,
) -> std::io::Result<usize> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if create {
        if target.exists() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("{} already exists", target.display()),
            ));
        }
        write_atomic(target, formatted_line.as_bytes())?;
        return Ok(1);
    }
    let existing = std::fs::read_to_string(target).unwrap_or_default();
    let mut lines: Vec<&str> = existing.lines().collect();
    let (at, new_head) = placement(&lines, heading);
    let mut line_no = at + 1;
    let new_head_str;
    if let Some(h) = new_head {
        new_head_str = h;
        if at > 0 && lines.get(at - 1).is_some_and(|l| !l.trim().is_empty()) {
            lines.insert(at, "");
            lines.insert(at + 1, &new_head_str);
            lines.insert(at + 2, formatted_line);
            line_no = at + 3;
        } else {
            lines.insert(at, &new_head_str);
            lines.insert(at + 1, formatted_line);
            line_no = at + 2;
        }
    } else {
        lines.insert(at, formatted_line);
    }
    let mut out = String::with_capacity(existing.len() + formatted_line.len() + 32);
    for l in lines {
        out.push_str(l);
        out.push('\n');
    }
    write_atomic(target, out.as_bytes())?;
    Ok(line_no)
}

/// Writes a meeting note under `<notes_root>/meetings/YYYY-MM-DD-<slug>.md`.
pub fn save_meeting_note(
    notes_root: &Path,
    title: &str,
    started: f64,
    brief_path: Option<&Path>,
    transcript_path: Option<&Path>,
    marks: &[crate::lamps::MeetingMark],
) -> std::io::Result<PathBuf> {
    let dir = notes_root.join("meetings");
    std::fs::create_dir_all(&dir)?;
    let day = time::iso_date(started);
    let slug = slugify(title);
    let mut dest = dir.join(format!("{day}-{slug}.md"));
    let mut n = 2usize;
    while dest.exists() {
        dest = dir.join(format!("{day}-{slug}-{n}.md"));
        n += 1;
    }
    let mut md = format!("# {title}\n\nDate: {day} {}\n", time::clock(started));
    if let Some(tp) = transcript_path {
        md.push_str(&format!("Transcript: `{}`\n", paths::tilde(tp)));
    }
    if let Some(bp) = brief_path
        && let Ok(brief) = std::fs::read_to_string(bp)
        && !brief.trim().is_empty()
    {
        md.push('\n');
        md.push_str(brief.trim());
        md.push('\n');
    }
    if !marks.is_empty() {
        md.push_str("\n## Marks\n\n");
        for (i, m) in marks.iter().enumerate() {
            match m.note.as_deref().filter(|s| !s.is_empty()) {
                Some(note) => md.push_str(&format!(
                    "- **{}** (Mark {}): {note}\n",
                    time::clock_hms(m.at),
                    i + 1
                )),
                None => md.push_str(&format!(
                    "- **{}** (Mark {})\n",
                    time::clock_hms(m.at),
                    i + 1
                )),
            }
        }
    }
    write_atomic(&dest, md.as_bytes())?;
    Ok(dest)
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "meeting".into()
    } else {
        out.chars().take(48).collect()
    }
}

fn write_atomic(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("note.md");
    let tmp = target.with_file_name(format!(".{name}.tmp.{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_inbox_append_and_create() {
        let root = std::env::temp_dir().join(format!("cc-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let signet = root.join("signet.md");
        std::fs::write(
            &signet,
            "# Signet\n\n## KMS\n\n- existing\n\n## Ports\n\n- 50051\n",
        )
        .unwrap();
        let docs = vec![docs::build_doc(
            signet.clone(),
            "signet.md".into(),
            std::fs::read_to_string(&signet).unwrap(),
            10.0,
            60,
        )];
        let cfg = Notes {
            root: root.display().to_string(),
            ..Notes::default()
        };

        let p = parse("@signet#KMS check sidecar #security", &docs, &cfg, 0.0).unwrap();
        assert_eq!(p.target, signet);
        assert_eq!(p.heading.as_deref(), Some("KMS"));
        assert!(p.adds_heading.is_none());
        let ln = apply(&p.target, p.heading.as_deref(), &p.formatted_line, p.create).unwrap();
        assert_eq!(ln, 6);
        let after = std::fs::read_to_string(&signet).unwrap();
        assert!(
            after.contains("- existing\n- 0:00 check sidecar")
                || after.contains("check sidecar #security"),
            "{after}"
        );

        let inbox = parse("quick thought #homelab", &docs, &cfg, 0.0).unwrap();
        assert!(inbox.target.ends_with("inbox.md"));
        assert!(inbox.adds_heading.is_some());
        apply(
            &inbox.target,
            inbox.heading.as_deref(),
            &inbox.formatted_line,
            inbox.create,
        )
        .unwrap();
        assert!(inbox.target.exists());

        let created = parse("/digitalturbine/new-plan First line", &docs, &cfg, 0.0).unwrap();
        assert!(created.create);
        apply(&created.target, None, &created.formatted_line, true).unwrap();
        assert!(apply(&created.target, None, "dup", true).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }
}
