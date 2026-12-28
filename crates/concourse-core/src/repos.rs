//! Git repos under the configured roots: a row each, with its branch read
//! straight from `.git/HEAD` (no git process).

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Repo {
    pub name: String,
    pub path: PathBuf,
    pub branch: Option<String>,
    /// When anything was last committed or checked out (`.git` changed).
    pub touched: f64,
}

/// Repos up to two levels below each root.
pub fn scan(roots: &[PathBuf]) -> Vec<Repo> {
    let mut entries = vec![];
    for root in roots {
        let Ok(rd) = std::fs::read_dir(root) else {
            continue;
        };
        for e in rd.flatten() {
            entries.push(e);
        }
    }
    let mut out = if entries.len() >= 16 {
        let chunk_size = (entries.len() / 24).clamp(8, 32);
        let num_chunks = entries.len().div_ceil(chunk_size);
        let parts: Vec<Vec<Repo>> = crate::pool::map_chunks(num_chunks, 5, |ci| {
            let start = ci * chunk_size;
            let end = (start + chunk_size).min(entries.len());
            let mut local = Vec::new();
            for e in &entries[start..end] {
                inspect_entry(e, 0, &mut local);
            }
            local
        });
        let mut merged = Vec::with_capacity(parts.iter().map(Vec::len).sum());
        for p in parts {
            merged.extend(p);
        }
        merged
    } else {
        let mut local = Vec::new();
        for e in &entries {
            inspect_entry(e, 0, &mut local);
        }
        local
    };
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn inspect_entry(e: &std::fs::DirEntry, depth: u32, out: &mut Vec<Repo>) {
    let Ok(ft) = e.file_type() else {
        return;
    };
    let p = e.path();
    if !(ft.is_dir() || (ft.is_symlink() && p.is_dir())) {
        return;
    }
    let name = e.file_name().to_string_lossy().into_owned();
    if name.starts_with('.') {
        return;
    }
    let git = p.join(".git");
    if let Ok(meta) = std::fs::metadata(&git) {
        let is_file = meta.is_file();
        let touched = if meta.is_dir() {
            mtime_secs(std::fs::metadata(git.join("index")).ok())
        } else {
            mtime_secs(Some(meta))
        };
        out.push(Repo {
            branch: branch_with_kind(&git, is_file),
            touched,
            name,
            path: p,
        });
    } else if depth < 1 {
        walk(&p, depth + 1, out);
    }
}

fn walk(dir: &Path, depth: u32, out: &mut Vec<Repo>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        inspect_entry(&e, depth, out);
    }
}

/// The checked out branch, or a short commit when detached. `.git` may be
/// a file pointing elsewhere (a worktree).
pub fn branch(git: &Path) -> Option<String> {
    branch_with_kind(git, git.is_file())
}

fn branch_with_kind(git: &Path, is_file: bool) -> Option<String> {
    let dir = if is_file {
        let text = std::fs::read_to_string(git).ok()?;
        let target = text.trim().strip_prefix("gitdir:")?.trim();
        let t = PathBuf::from(target);
        if t.is_absolute() {
            t
        } else {
            git.parent()?.join(t)
        }
    } else {
        git.to_path_buf()
    };
    let head = std::fs::read_to_string(dir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref: refs/heads/") {
        Some(b) => Some(b.to_string()),
        None => Some(head.chars().take(7).collect()),
    }
}

fn mtime_secs(meta: Option<std::fs::Metadata>) -> f64 {
    meta.and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64())
}

/// The repo that holds `path`, by walking up to a `.git`.
pub fn root_of(path: &Path) -> Option<PathBuf> {
    let mut p = Some(path);
    while let Some(d) = p {
        if d.join(".git").exists() {
            return Some(d.to_path_buf());
        }
        p = d.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_repos_and_branches() {
        let d = std::env::temp_dir().join(format!("cc-repos-{}", std::process::id()));
        let a = d.join("alpha/.git");
        let b = d.join("group/beta/.git");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(b.join("HEAD"), "4dde6af0123456\n").unwrap();
        std::fs::create_dir_all(d.join("plain/deeper/deepest/.git")).unwrap();
        let r = scan(std::slice::from_ref(&d));
        let found: Vec<_> = r
            .iter()
            .map(|r| (r.name.as_str(), r.branch.as_deref()))
            .collect();
        assert_eq!(
            found,
            vec![("alpha", Some("main")), ("beta", Some("4dde6af"))]
        );
        assert_eq!(root_of(&d.join("alpha/src/x")), Some(d.join("alpha")));
        let _ = std::fs::remove_dir_all(d);
    }
}
