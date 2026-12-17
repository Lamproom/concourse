//! Desktop entries (`.desktop` files): the apps the box launches.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Entry {
    /// `kitty.desktop`, `org.gnome.seahorse.Application.desktop`.
    pub id: String,
    pub name: String,
    pub generic: String,
    pub comment: String,
    pub keywords: Vec<String>,
    pub exec: Vec<String>,
    pub icon: String,
    pub terminal: bool,
    pub wm_class: String,
    pub path: PathBuf,
}

/// The folders desktop entries live in, most important first.
pub fn dirs() -> Vec<PathBuf> {
    let home = crate::paths::home();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut out = vec![data_home.join("applications")];
    for d in data_dirs.split(':').filter(|d| !d.is_empty()) {
        let p = PathBuf::from(d).join("applications");
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// Every app to show, from `dirs`: the first entry with an id wins, and
/// hidden ones (NoDisplay, Hidden, not for this desktop) hide the id.
pub fn load(dirs: &[PathBuf], desktops: &[String]) -> Vec<Entry> {
    let mut seen = BTreeSet::new();
    let mut out = vec![];
    for dir in dirs {
        let mut files = vec![];
        walk(dir, dir, &mut files, 0);
        files.sort();
        for (id, path) in files {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if let Some(mut e) = parse(&text, desktops) {
                e.id = id;
                e.path = path;
                out.push(e);
            }
        }
    }
    out
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>, depth: u32) {
    if depth > 3 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(root, &p, out, depth + 1);
        } else if p.extension().is_some_and(|x| x == "desktop")
            && let Ok(rel) = p.strip_prefix(root)
        {
            out.push((rel.to_string_lossy().replace('/', "-"), p));
        }
    }
}

/// The desktops this session is (`XDG_CURRENT_DESKTOP`, colon separated).
pub fn current_desktops() -> Vec<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect()
}

/// An entry's `[Desktop Entry]` group, or `None` when it is not an app to
/// show. `desktops` are this session's names, lower case.
pub fn parse(text: &str, desktops: &[String]) -> Option<Entry> {
    let mut e = Entry::default();
    let mut in_group = false;
    let mut kind = String::new();
    let mut hidden = false;
    let mut only: Option<Vec<String>> = None;
    let mut not: Vec<String> = vec![];
    let mut exec = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_group = line == "[Desktop Entry]";
            continue;
        }
        if !in_group {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        let list = || -> Vec<String> {
            v.split(';')
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        };
        match k {
            "Type" => kind = v.into(),
            "Name" => e.name = unescape(v),
            "GenericName" => e.generic = unescape(v),
            "Comment" => e.comment = unescape(v),
            "Keywords" => {
                e.keywords = v
                    .split(';')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
            "Exec" => exec = v.into(),
            "Icon" => e.icon = v.into(),
            "Terminal" => e.terminal = v == "true",
            "NoDisplay" | "Hidden" => hidden |= v == "true",
            "OnlyShowIn" => only = Some(list()),
            "NotShowIn" => not = list(),
            "StartupWMClass" => e.wm_class = v.into(),
            _ => {}
        }
    }
    if kind != "Application" || hidden || e.name.is_empty() || exec.is_empty() {
        return None;
    }
    if let Some(only) = only
        && !only.iter().any(|d| desktops.contains(d))
    {
        return None;
    }
    if not.iter().any(|d| desktops.contains(d)) {
        return None;
    }
    e.exec = exec_argv(&exec)?;
    if e.exec.is_empty() {
        return None;
    }
    Some(e)
}

fn unescape(v: &str) -> String {
    let mut out = String::new();
    let mut cs = v.chars();
    while let Some(c) = cs.next() {
        if c == '\\' {
            match cs.next() {
                Some('s') => out.push(' '),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The Exec line as argv, with the field codes (`%U`, `%f`, ...) dropped:
/// the box opens apps with nothing to open.
pub fn exec_argv(exec: &str) -> Option<Vec<String>> {
    let exec = unescape_exec_string(exec);
    let mut out = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    let mut cs = exec.chars().peekable();
    while let Some(c) = cs.next() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            '\\' if quoted => {
                if let Some(n) = cs.next() {
                    cur.push(n);
                }
            }
            ' ' | '\t' if !quoted => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            '%' => match cs.next() {
                Some('%') => cur.push('%'),
                Some(_) => any = any || !cur.is_empty(),
                None => {}
            },
            c => cur.push(c),
        }
    }
    if quoted {
        return None;
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out.retain(|a| !a.is_empty());
    Some(out)
}

/// The desktop entry spec escapes Exec twice: once as a string value
/// (`\\` for a backslash), then by its own quoting rules.
fn unescape_exec_string(v: &str) -> String {
    v.replace("\\\\", "\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHROME: &str = "[Desktop Entry]
Version=1.0
Name=Chrome (work)
GenericName=Web Browser
Comment=Access the Internet
Exec=/usr/bin/google-chrome-stable --profile-directory=\"Profile 1\" %U
Icon=google-chrome
Type=Application
Keywords=browser;web;
StartupWMClass=chrome-work

[Desktop Action new-window]
Name=New Window
Exec=/usr/bin/google-chrome-stable --new-window
";

    #[test]
    fn reads_an_app() {
        let e = parse(CHROME, &["hyprland".into()]).unwrap();
        assert_eq!(e.name, "Chrome (work)");
        assert_eq!(
            e.exec,
            vec![
                "/usr/bin/google-chrome-stable",
                "--profile-directory=Profile 1"
            ]
        );
        assert_eq!(e.keywords, vec!["browser", "web"]);
        assert_eq!(e.wm_class, "chrome-work");
    }

    #[test]
    fn hides_what_should_hide() {
        let nodisplay = CHROME.replace("Type=Application", "Type=Application\nNoDisplay=true");
        assert!(parse(&nodisplay, &[]).is_none());
        let gnome = CHROME.replace("Type=Application", "Type=Application\nOnlyShowIn=GNOME;");
        assert!(parse(&gnome, &["hyprland".into()]).is_none());
        assert!(parse(&gnome, &["gnome".into()]).is_some());
        let link = CHROME.replace("Type=Application", "Type=Link");
        assert!(parse(&link, &[]).is_none());
    }

    #[test]
    fn exec_quoting() {
        assert_eq!(exec_argv("kitty").unwrap(), vec!["kitty"]);
        assert_eq!(
            exec_argv("sh -c \"echo \\\"hi\\\" %%\" %f").unwrap(),
            vec!["sh", "-c", "echo \"hi\" %"]
        );
        assert_eq!(exec_argv("app --x=%u").unwrap(), vec!["app", "--x="]);
        assert!(exec_argv("bad \"quote").is_none());
    }

    #[test]
    fn ids_follow_subfolders_and_first_wins() {
        let root = std::env::temp_dir().join(format!("cc-desktop-{}", std::process::id()));
        let a = root.join("a");
        let b = root.join("b");
        std::fs::create_dir_all(a.join("kde")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("kde/x.desktop"), CHROME).unwrap();
        std::fs::write(a.join("chrome.desktop"), CHROME).unwrap();
        std::fs::write(
            b.join("chrome.desktop"),
            CHROME.replace("Chrome (work)", "Other"),
        )
        .unwrap();
        let es = load(&[a, b], &[]);
        let ids: Vec<_> = es
            .iter()
            .map(|e| (e.id.as_str(), e.name.as_str()))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("chrome.desktop", "Chrome (work)"),
                ("kde-x.desktop", "Chrome (work)")
            ]
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
