//! The file index: one line per file or folder, `mtime<TAB>path`, written by
//! the daemon from `fd` and read by the box when file search opens.

use crate::config::Files;
use crate::matcher::Ranker;
use std::path::{Path, PathBuf};

/// fd's arguments for the configured roots. Hidden files and what
/// .gitignore lists stay out (fd's defaults), and so does each exclude.
pub fn fd_args(cfg: &Files) -> Vec<String> {
    let mut a: Vec<String> = [
        "--type",
        "f",
        "--type",
        "d",
        "--absolute-path",
        "--color",
        "never",
        "--no-require-git",
    ]
    .map(String::from)
    .to_vec();
    for x in &cfg.exclude {
        a.push("--exclude".into());
        a.push(x.clone());
    }
    a.push(".".into());
    for r in &cfg.roots {
        a.push(crate::paths::expand(r).display().to_string());
    }
    a
}

/// One indexed path.
#[derive(Debug, Clone, PartialEq)]
pub struct Indexed {
    pub path: String,
    pub mtime: f64,
    pub dir: bool,
}

/// Writes the index for `paths` (as fd printed them; folders end in `/`).
/// Each one is stat'ed for its time.
pub fn write_index(out: &Path, paths: impl Iterator<Item = String>) -> std::io::Result<usize> {
    use std::io::Write;
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = out.with_extension("tmp");
    let mut w = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
    let mut n = 0;
    for p in paths {
        let t = std::fs::symlink_metadata(p.trim_end_matches('/'))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        writeln!(w, "{t}\t{p}")?;
        n += 1;
    }
    w.flush()?;
    drop(w);
    std::fs::rename(tmp, out)?;
    Ok(n)
}

pub fn read_index(path: &Path) -> Vec<Indexed> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return vec![];
    };
    text.lines()
        .filter_map(|l| {
            let (t, p) = l.split_once('\t')?;
            Some(Indexed {
                dir: p.ends_with('/'),
                path: p.trim_end_matches('/').to_string(),
                mtime: t.parse().unwrap_or(0.0),
            })
        })
        .collect()
}

/// The index's age in seconds, if there is one.
pub fn age(path: &Path, now: f64) -> Option<f64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    let t = t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
    Some((now - t).max(0.0))
}

/// The best `limit` paths for `query`: the match first, then how recently
/// it changed, then whether it sits in a repo root you work in.
pub fn search(
    index: &[Indexed],
    query: &str,
    now: f64,
    work: &[PathBuf],
    limit: usize,
) -> Vec<usize> {
    let mut r = Ranker::paths(query);
    let work: Vec<String> = work.iter().map(|p| p.display().to_string()).collect();
    let mut scored: Vec<(usize, f64)> = index
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            let m = r.score(&f.path)? as f64;
            let days = ((now - f.mtime) / 86400.0).max(0.0);
            let fresh = 30.0 / (1.0 + days / 7.0);
            let at_work = if work.iter().any(|w| f.path.starts_with(w.as_str())) {
                15.0
            } else {
                0.0
            };
            // Shallow paths are what people mean more often.
            let depth = f.path.matches('/').count() as f64;
            Some((i, m + fresh + at_work - depth))
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored.truncate(limit);
    scored.into_iter().map(|(i, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_name_roots_and_excludes() {
        let cfg = Files {
            roots: vec!["/r".into()],
            exclude: vec!["go/pkg".into()],
            fresh: 60,
            every: 10,
        };
        let a = fd_args(&cfg);
        assert!(a.windows(2).any(|w| w == ["--exclude", "go/pkg"]));
        assert_eq!(a.last().unwrap(), "/r");
    }

    #[test]
    fn writes_and_reads() {
        let d = std::env::temp_dir().join(format!("cc-files-{}", std::process::id()));
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("sub/a.txt"), "x").unwrap();
        let idx = d.join("idx");
        let paths = vec![
            format!("{}/sub/", d.display()),
            format!("{}/sub/a.txt", d.display()),
        ];
        assert_eq!(write_index(&idx, paths.into_iter()).unwrap(), 2);
        let r = read_index(&idx);
        assert!(r[0].dir && !r[1].dir);
        assert!(r[1].mtime > 0.0);
        assert!(r[1].path.ends_with("sub/a.txt"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn recent_and_at_work_rank_first() {
        let idx = vec![
            Indexed {
                path: "/h/old/funnel.md".into(),
                mtime: 0.0,
                dir: false,
            },
            Indexed {
                path: "/h/Sites/k/docs/funnel.md".into(),
                mtime: 1000.0 * 86400.0,
                dir: false,
            },
        ];
        let order = search(&idx, "funnel", 1000.0 * 86400.0, &["/h/Sites".into()], 10);
        assert_eq!(order[0], 1);
    }
}
