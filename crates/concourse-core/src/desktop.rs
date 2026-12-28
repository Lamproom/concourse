//! Desktop entries (`.desktop` files): the apps the box launches.

use std::borrow::Cow;
use std::collections::HashSet;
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
    let mut seen = HashSet::new();
    let mut out = vec![];
    for dir in dirs {
        let mut files = vec![];
        walk(dir, dir, &mut files, 0);
        files.sort();
        for (id, path) in files {
            if seen.contains(&id) {
                continue;
            }
            seen.insert(id.clone());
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
        let Ok(ft) = e.file_type() else {
            continue;
        };
        let p = e.path();
        let is_dir = ft.is_dir() || (ft.is_symlink() && p.is_dir());
        if is_dir {
            walk(root, &p, out, depth + 1);
        } else if p.extension().is_some_and(|x| x == "desktop") {
            let id = if depth == 0 {
                e.file_name().to_string_lossy().into_owned()
            } else if let Ok(rel) = p.strip_prefix(root) {
                rel.to_string_lossy().replace('/', "-")
            } else {
                continue;
            };
            out.push((id, p));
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
    let mut in_group = false;
    let mut seen_entry = false;
    let mut kind = "";
    let mut name = "";
    let mut generic = "";
    let mut comment = "";
    let mut keywords = "";
    let mut exec = "";
    let mut icon = "";
    let mut wm_class = "";
    let mut terminal = false;
    let mut only: Option<&str> = None;
    let mut not: Option<&str> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            if seen_entry {
                break;
            }
            in_group = line == "[Desktop Entry]";
            if in_group {
                seen_entry = true;
            }
            continue;
        }
        if !in_group {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "Type" => kind = v,
            "Name" => name = v,
            "GenericName" => generic = v,
            "Comment" => comment = v,
            "Keywords" => keywords = v,
            "Exec" => exec = v,
            "Icon" => icon = v,
            "Terminal" => terminal = v == "true",
            "NoDisplay" | "Hidden" => {
                if v == "true" {
                    return None;
                }
            }
            "OnlyShowIn" => only = Some(v),
            "NotShowIn" => not = Some(v),
            "StartupWMClass" => wm_class = v,
            _ => {}
        }
    }
    if kind != "Application" || name.is_empty() || exec.is_empty() {
        return None;
    }
    let list_matches = |raw: &str| {
        raw.split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .any(|s| desktops.iter().any(|d| s.eq_ignore_ascii_case(d)))
    };
    if let Some(only) = only
        && !list_matches(only)
    {
        return None;
    }
    if let Some(not) = not
        && list_matches(not)
    {
        return None;
    }
    let name = unescape(name);
    if name.is_empty() {
        return None;
    }
    let exec_vec = exec_argv(exec)?;
    if exec_vec.is_empty() {
        return None;
    }
    Some(Entry {
        id: String::new(),
        name,
        generic: unescape(generic),
        comment: unescape(comment),
        keywords: if keywords.is_empty() {
            vec![]
        } else {
            let mut kws = Vec::with_capacity(4);
            for s in keywords.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                kws.push(String::from(s));
            }
            kws
        },
        exec: exec_vec,
        icon: icon.into(),
        terminal,
        wm_class: wm_class.into(),
        path: PathBuf::new(),
    })
}

fn unescape(v: &str) -> String {
    if !v.contains('\\') {
        return v.to_string();
    }
    let mut out = String::with_capacity(v.len());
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
    if !exec.contains(['"', '\\']) {
        let mut out = Vec::with_capacity(4);
        for tok in exec.split([' ', '\t']) {
            if tok.is_empty() {
                continue;
            }
            if !tok.contains('%') {
                out.push(tok.to_string());
                continue;
            }
            let mut cur = String::with_capacity(tok.len());
            let mut cs = tok.chars();
            while let Some(c) = cs.next() {
                if c == '%' {
                    match cs.next() {
                        Some('%') => cur.push('%'),
                        Some(_) => {}
                        None => {}
                    }
                } else {
                    cur.push(c);
                }
            }
            if !cur.is_empty() {
                out.push(cur);
            }
        }
        return Some(out);
    }
    let exec = unescape_exec_string(exec);
    let mut out = Vec::with_capacity(4);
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
fn unescape_exec_string(v: &str) -> Cow<'_, str> {
    if v.contains("\\\\") {
        Cow::Owned(v.replace("\\\\", "\\"))
    } else {
        Cow::Borrowed(v)
    }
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
        assert_eq!(exec_argv("app %U %%foo %").unwrap(), vec!["app", "%foo"]);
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
