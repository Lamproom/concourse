//! Desktop entries (`.desktop` files): the apps the box launches.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet, VecDeque};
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
    pub raw_exec: String,
    pub mime_types: Vec<String>,
    pub no_display: bool,
    pub wrong_desktop: bool,
    pub icon: String,
    pub terminal: bool,
    pub wm_class: String,
    pub path: PathBuf,
}

/// The XDG data roots, most important first (`$XDG_DATA_HOME`, then `$XDG_DATA_DIRS`).
pub fn data_dirs() -> Vec<PathBuf> {
    let home = crate::paths::home();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut out = vec![data_home];
    for d in data_dirs.split(':').filter(|d| !d.is_empty()) {
        let p = PathBuf::from(d);
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// The folders desktop entries live in, most important first.
pub fn dirs() -> Vec<PathBuf> {
    data_dirs()
        .into_iter()
        .map(|d| d.join("applications"))
        .collect()
}

/// Every application entry from `dirs`, including `NoDisplay=true` MIME
/// handlers and entries marked for another desktop (`wrong_desktop`).
/// The first entry with an id wins, and `Hidden=true` or invalid entries mask lower dirs.
pub fn load_all(dirs: &[PathBuf], desktops: &[String]) -> Vec<Entry> {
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
            if let Some(mut e) = parse_with_nodisplay(&text, desktops) {
                e.id = id;
                e.path = path;
                out.push(e);
            }
        }
    }
    out
}

/// Every app to show, from `dirs`: the first entry with an id wins, and
/// hidden ones (NoDisplay, Hidden, not for this desktop) hide the id.
pub fn load(dirs: &[PathBuf], desktops: &[String]) -> Vec<Entry> {
    load_all(dirs, desktops)
        .into_iter()
        .filter(|e| !e.no_display && !e.wrong_desktop)
        .collect()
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
    parse_with_nodisplay(text, desktops).filter(|e| !e.no_display && !e.wrong_desktop)
}

/// Like [`parse`], but keeps `NoDisplay=true` and wrong-desktop entries
/// (marking `entry.no_display` / `entry.wrong_desktop`) so MIME handler
/// pickers can list hidden handlers and an explicit current default.
pub fn parse_with_nodisplay(text: &str, desktops: &[String]) -> Option<Entry> {
    let mut in_group = false;
    let mut seen_entry = false;
    let mut kind = "";
    let mut name = "";
    let mut generic = "";
    let mut comment = "";
    let mut keywords = "";
    let mut exec = "";
    let mut try_exec = "";
    let mut mime_raw = "";
    let mut icon = "";
    let mut wm_class = "";
    let mut terminal = false;
    let mut no_display = false;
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
            "TryExec" => try_exec = v,
            "MimeType" => mime_raw = v,
            "Icon" => icon = v,
            "Terminal" => terminal = v == "true",
            "Hidden" => {
                if v.eq_ignore_ascii_case("true") {
                    return None;
                }
            }
            "NoDisplay" => {
                no_display = v.eq_ignore_ascii_case("true");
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
    if !try_exec.is_empty() {
        let p = Path::new(try_exec);
        let ok = if p.is_absolute() {
            p.exists()
        } else {
            crate::paths::have_program(try_exec)
        };
        if !ok {
            return None;
        }
    }
    let list_matches = |raw: &str| {
        raw.split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .any(|s| desktops.iter().any(|d| s.eq_ignore_ascii_case(d)))
    };
    let wrong_desktop = only.is_some_and(|o| !list_matches(o)) || not.is_some_and(list_matches);
    let name = unescape(name);
    if name.is_empty() {
        return None;
    }
    let exec_vec = exec_argv(exec)?;
    if exec_vec.is_empty() {
        return None;
    }
    let mut mime_types = Vec::new();
    if !mime_raw.is_empty() {
        for s in mime_raw.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            let lower = s.to_ascii_lowercase();
            if !mime_types.contains(&lower) {
                mime_types.push(lower);
            }
        }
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
        raw_exec: exec.to_owned(),
        mime_types,
        no_display,
        wrong_desktop,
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
    if !exec.contains(['"', '\'', '\\']) {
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
    let mut quote: Option<char> = None;
    let mut any = false;
    let mut cs = exec.chars().peekable();
    while let Some(c) = cs.next() {
        match c {
            '"' | '\'' if quote.is_none() => {
                quote = Some(c);
                any = true;
            }
            c if quote == Some(c) => quote = None,
            '\\' if quote != Some('\'') => {
                if let Some(n) = cs.next() {
                    if quote.is_some() && !matches!(n, '"' | '\\' | '`' | '$') {
                        cur.push('\\');
                    }
                    cur.push(n);
                }
            }
            ' ' | '\t' if quote.is_none() => {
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
    if quote.is_some() {
        return None;
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out.retain(|a| !a.is_empty());
    Some(out)
}

/// Encodes `path` as a `file://` URI using RFC 3986 unreserved bytes plus `/`.
pub fn file_uri(path: &Path) -> String {
    use std::fmt::Write;
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str());
    #[cfg(not(unix))]
    let bytes = path.to_string_lossy().as_bytes().to_vec();
    let mut out = String::with_capacity(7 + bytes.len());
    out.push_str("file://");
    for b in bytes {
        let b = *b;
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Expands `entry`'s `Exec` line to open `path`, substituting Desktop Entry
/// Spec field codes without re-splitting substituted values.
pub fn exec_argv_for_file(entry: &Entry, path: &Path) -> Option<Vec<String>> {
    let path_str = path.to_string_lossy();
    if entry.raw_exec.is_empty() {
        if entry.exec.is_empty() {
            return None;
        }
        let mut v = entry.exec.clone();
        v.push(path_str.into_owned());
        return Some(v);
    }
    let exec = unescape_exec_string(&entry.raw_exec);
    let mut out = Vec::with_capacity(6);
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut any = false;
    let mut used_file = false;
    let mut cs = exec.chars().peekable();
    while let Some(c) = cs.next() {
        match c {
            '"' | '\'' if quote.is_none() => {
                quote = Some(c);
                any = true;
            }
            c if quote == Some(c) => quote = None,
            '\\' if quote != Some('\'') => {
                if let Some(n) = cs.next() {
                    if quote.is_some() && !matches!(n, '"' | '\\' | '`' | '$') {
                        cur.push('\\');
                    }
                    cur.push(n);
                }
            }
            ' ' | '\t' if quote.is_none() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            '%' => match cs.next() {
                Some('%') => {
                    cur.push('%');
                    any = true;
                }
                Some('f' | 'F') => {
                    if quote.is_some() && !(cur.is_empty() && cs.peek() == quote.as_ref()) {
                        return None;
                    }
                    cur.push_str(&path_str);
                    used_file = true;
                    any = true;
                }
                Some('u' | 'U') => {
                    if quote.is_some() && !(cur.is_empty() && cs.peek() == quote.as_ref()) {
                        return None;
                    }
                    cur.push_str(&file_uri(path));
                    used_file = true;
                    any = true;
                }
                Some('c') => {
                    cur.push_str(&entry.name);
                    any = true;
                }
                Some('k') => {
                    cur.push_str(&entry.path.to_string_lossy());
                    any = true;
                }
                Some('i') => {
                    let standalone = cur.is_empty()
                        && !any
                        && quote.is_none()
                        && cs.peek().is_none_or(|n| matches!(n, ' ' | '\t'));
                    if standalone && !entry.icon.is_empty() {
                        out.push("--icon".to_owned());
                        out.push(entry.icon.clone());
                    }
                }
                Some(_) | None => {}
            },
            c => cur.push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    if !out.is_empty() && !used_file {
        out.push(path_str.into_owned());
    }
    (!out.is_empty()).then_some(out)
}

/// Shared MIME alias and subclass database loaded from `<data_dir>/mime/`.
#[derive(Debug, Clone, Default)]
pub struct MimeDb {
    to_canonical: BTreeMap<String, String>,
    to_aliases: BTreeMap<String, Vec<String>>,
    subclasses: BTreeMap<String, Vec<String>>,
}

impl MimeDb {
    pub fn load(data_dirs: &[PathBuf]) -> Self {
        let mut out = Self::default();
        for dir in data_dirs {
            let path = dir.join("mime").join("aliases");
            if let Ok(raw) = std::fs::read_to_string(&path) {
                for line in raw.lines() {
                    let t = line.trim();
                    if t.is_empty() || t.starts_with('#') {
                        continue;
                    }
                    let mut parts = t.split_whitespace();
                    let (Some(alias), Some(canon)) = (parts.next(), parts.next()) else {
                        continue;
                    };
                    let alias = alias.to_ascii_lowercase();
                    let canon = canon.to_ascii_lowercase();
                    if alias == canon {
                        continue;
                    }
                    out.to_canonical.entry(alias).or_insert(canon);
                }
            }
            let sub_path = dir.join("mime").join("subclasses");
            if let Ok(raw) = std::fs::read_to_string(&sub_path) {
                for line in raw.lines() {
                    let t = line.trim();
                    if t.is_empty() || t.starts_with('#') {
                        continue;
                    }
                    let mut parts = t.split_whitespace();
                    let (Some(child), Some(parent)) = (parts.next(), parts.next()) else {
                        continue;
                    };
                    let child = child.to_ascii_lowercase();
                    let parent = parent.to_ascii_lowercase();
                    if child == parent {
                        continue;
                    }
                    let list = out.subclasses.entry(child).or_default();
                    if !list.contains(&parent) {
                        list.push(parent);
                    }
                }
            }
        }
        for (alias, canon) in &out.to_canonical {
            let list = out.to_aliases.entry(canon.clone()).or_default();
            if !list.contains(alias) {
                list.push(alias.clone());
            }
        }
        out
    }

    fn equivalents(&self, mime: &str) -> Vec<String> {
        let canon = self
            .to_canonical
            .get(mime)
            .map(String::as_str)
            .unwrap_or(mime);
        let mut out = Vec::new();
        if canon != mime && !self.to_canonical.contains_key(canon) {
            out.push(canon.to_owned());
        }
        if let Some(aliases) = self.to_aliases.get(canon) {
            for a in aliases {
                if a != mime && self.to_canonical.get(a).map(String::as_str) == Some(canon) {
                    out.push(a.clone());
                }
            }
        }
        out
    }

    /// Returns `(direct, inherited)` lowercase MIME sets for `mime`.
    pub fn match_sets(&self, mime: &str) -> (Vec<String>, Vec<String>) {
        let lower = mime.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let mut direct = vec![lower.clone()];
        for eq in self.equivalents(&lower) {
            if !direct.contains(&eq) {
                direct.push(eq);
            }
        }

        let mut visited: HashSet<String> = direct.iter().cloned().collect();
        let mut queue: VecDeque<(String, usize)> = direct.iter().cloned().map(|m| (m, 0)).collect();
        let mut inherited = Vec::new();
        let mut push_inherited = |m: String, next_d: usize, q: &mut VecDeque<(String, usize)>| {
            if m == "application/octet-stream" || !visited.insert(m.clone()) {
                return;
            }
            inherited.push(m.clone());
            if next_d < 6 {
                q.push_back((m, next_d));
            }
        };

        while let Some((cur, depth)) = queue.pop_front() {
            if depth >= 6 {
                continue;
            }
            if let Some(parents) = self.subclasses.get(&cur) {
                for parent in parents {
                    push_inherited(parent.clone(), depth + 1, &mut queue);
                    for eq in self.equivalents(parent) {
                        push_inherited(eq, depth + 1, &mut queue);
                    }
                }
            }
        }
        if lower.starts_with("text/") && lower != "text/plain" {
            let tp = "text/plain".to_owned();
            if visited.insert(tp.clone()) {
                inherited.push(tp.clone());
                for eq in self.equivalents(&tp) {
                    if visited.insert(eq.clone()) {
                        inherited.push(eq);
                    }
                }
            }
        }
        (direct, inherited)
    }
}

/// Handlers partitioned into recommended matches (default first, then direct,
/// then inherited) and all remaining visible applications.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OpenWithList {
    pub recommended: Vec<(Entry, bool)>,
    pub others: Vec<Entry>,
}

pub fn handlers_for_mime(
    entries: &[Entry],
    db: &MimeDb,
    mime: &str,
    current_default: Option<&str>,
) -> OpenWithList {
    let lower = mime.trim().to_ascii_lowercase();
    let mut used = HashSet::new();
    let mut recommended = Vec::new();
    let mut others = Vec::new();

    let by_name = |a: &&Entry, b: &&Entry| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.no_display.cmp(&b.no_display))
            .then_with(|| a.id.cmp(&b.id))
    };
    let is_dup_nodisplay = |rec: &[(Entry, bool)], e: &Entry| {
        e.no_display
            && rec.iter().any(|(existing, _)| {
                existing.name.eq_ignore_ascii_case(&e.name) && existing.raw_exec == e.raw_exec
            })
    };

    if let Some(def_id) = current_default
        && let Some(entry) = entries.iter().find(|e| e.id == def_id)
    {
        used.insert(entry.id.as_str());
        recommended.push((entry.clone(), true));
    }

    if !lower.is_empty() {
        let (direct, inherited) = db.match_sets(&lower);
        let mut dir_hits: Vec<&Entry> = entries
            .iter()
            .filter(|e| !e.wrong_desktop && !used.contains(e.id.as_str()))
            .filter(|e| e.mime_types.iter().any(|m| direct.contains(m)))
            .collect();
        dir_hits.sort_by(by_name);
        for e in dir_hits {
            used.insert(e.id.as_str());
            if !is_dup_nodisplay(&recommended, e) {
                recommended.push((e.clone(), false));
            }
        }

        let mut inh_hits: Vec<&Entry> = entries
            .iter()
            .filter(|e| !e.wrong_desktop && !used.contains(e.id.as_str()))
            .filter(|e| e.mime_types.iter().any(|m| inherited.contains(m)))
            .collect();
        inh_hits.sort_by(by_name);
        for e in inh_hits {
            used.insert(e.id.as_str());
            if !is_dup_nodisplay(&recommended, e) {
                recommended.push((e.clone(), false));
            }
        }
    }

    let mut rest: Vec<&Entry> = entries
        .iter()
        .filter(|e| !e.no_display && !e.wrong_desktop && !used.contains(e.id.as_str()))
        .collect();
    rest.sort_by(by_name);
    for e in rest {
        others.push(e.clone());
    }

    OpenWithList {
        recommended,
        others,
    }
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
        assert_eq!(
            exec_argv(r#"sh -c 'cd /srv && ./run "x"' my\ app"#).unwrap(),
            vec!["sh", "-c", r#"cd /srv && ./run "x""#, "my app"]
        );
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

    #[test]
    fn parses_mime_nodisplay_hidden_and_tryexec() {
        let root = std::env::temp_dir().join(format!("cc-desktop-mime-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let a = root.join("a");
        let b = root.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();

        let okular = "[Desktop Entry]
Type=Application
Name=Okular PDF
Exec=okular %U
Icon=okular
NoDisplay=true
MimeType=Application/PDF;application/pdf;application/x-pdf;
";
        let masked = "[Desktop Entry]\nType=Application\nName=Masked\nExec=true\nMimeType=application/pdf;\n";
        let mask_override =
            "[Desktop Entry]\nType=Application\nName=Masked\nExec=true\nHidden=true\n";
        let missing_try = "[Desktop Entry]\nType=Application\nName=NoBin\nExec=true\nTryExec=/definitely/missing/bin\n";

        std::fs::write(a.join("masked.desktop"), mask_override).unwrap();
        std::fs::write(b.join("masked.desktop"), masked).unwrap();
        std::fs::write(b.join("okular.desktop"), okular).unwrap();
        std::fs::write(b.join("nobin.desktop"), missing_try).unwrap();

        let all = load_all(&[a.clone(), b.clone()], &[]);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, "okular.desktop");
        assert!(all[0].no_display);
        assert_eq!(
            all[0].mime_types,
            vec!["application/pdf", "application/x-pdf"]
        );
        assert!(load(&[a, b], &[]).is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn exec_argv_for_file_expands_codes_and_encodes_uri() {
        let path = Path::new("/tmp/my doc #1?x=100%.pdf");
        let uri = file_uri(path);
        assert_eq!(uri, "file:///tmp/my%20doc%20%231%3Fx%3D100%25.pdf");

        let e_uri = Entry {
            name: "Viewer".into(),
            icon: "viewer-icon".into(),
            raw_exec: "viewer %i %U %c %k %% %d".into(),
            path: PathBuf::from("/usr/share/applications/viewer.desktop"),
            ..Default::default()
        };
        assert_eq!(
            exec_argv_for_file(&e_uri, path).unwrap(),
            vec![
                "viewer",
                "--icon",
                "viewer-icon",
                "file:///tmp/my%20doc%20%231%3Fx%3D100%25.pdf",
                "Viewer",
                "/usr/share/applications/viewer.desktop",
                "%",
            ]
        );

        let e_plain = Entry {
            name: "Plain".into(),
            raw_exec: "plain-app --flag".into(),
            ..Default::default()
        };
        assert_eq!(
            exec_argv_for_file(&e_plain, Path::new("/tmp/a b.txt")).unwrap(),
            vec!["plain-app", "--flag", "/tmp/a b.txt"]
        );

        let e_bad = Entry {
            raw_exec: "app \"unclosed %f".into(),
            ..Default::default()
        };
        assert!(exec_argv_for_file(&e_bad, path).is_none());

        let e_quoted_f = Entry {
            raw_exec: "sh -c \"cat %f\"".into(),
            ..Default::default()
        };
        assert!(exec_argv_for_file(&e_quoted_f, path).is_none());

        let e_quoted_u = Entry {
            raw_exec: "sh -c \"open %u\"".into(),
            ..Default::default()
        };
        assert!(exec_argv_for_file(&e_quoted_u, path).is_none());

        let e_quoted_compound = Entry {
            raw_exec: "sh -c \"%f && true\"".into(),
            ..Default::default()
        };
        assert!(exec_argv_for_file(&e_quoted_compound, path).is_none());

        let e_sole_quoted_f = Entry {
            raw_exec: "app \"%f\"".into(),
            ..Default::default()
        };
        assert_eq!(
            exec_argv_for_file(&e_sole_quoted_f, path).unwrap(),
            vec!["app", "/tmp/my doc #1?x=100%.pdf"]
        );

        let e_sole_quoted_u = Entry {
            raw_exec: "app \"%U\"".into(),
            ..Default::default()
        };
        assert_eq!(
            exec_argv_for_file(&e_sole_quoted_u, path).unwrap(),
            vec!["app", "file:///tmp/my%20doc%20%231%3Fx%3D100%25.pdf"]
        );
    }

    #[test]
    fn handlers_dedup_nodisplay_and_keep_wrong_desktop_default() {
        let db = MimeDb::default();
        let chrome_local = Entry {
            id: "google-chrome.desktop".into(),
            name: "Google Chrome".into(),
            raw_exec: "/usr/bin/google-chrome-stable %U".into(),
            no_display: true,
            mime_types: vec!["application/pdf".into()],
            ..Default::default()
        };
        let chrome_stock = Entry {
            id: "com.google.Chrome.desktop".into(),
            name: "Google Chrome".into(),
            generic: "Web Browser".into(),
            raw_exec: "/usr/bin/google-chrome-stable %U".into(),
            no_display: true,
            mime_types: vec!["application/pdf".into()],
            ..Default::default()
        };
        let okular_md = Entry {
            id: "okularApplication_md.desktop".into(),
            name: "Okular".into(),
            raw_exec: "okular %U".into(),
            no_display: true,
            mime_types: vec!["text/markdown".into()],
            ..Default::default()
        };
        let okular_txt = Entry {
            id: "okularApplication_txt.desktop".into(),
            name: "Okular".into(),
            raw_exec: "okular %U".into(),
            no_display: true,
            mime_types: vec!["text/plain".into()],
            ..Default::default()
        };
        let gnome_only = Entry {
            id: "gnome-pdf.desktop".into(),
            name: "GNOME PDF".into(),
            raw_exec: "evince %U".into(),
            wrong_desktop: true,
            mime_types: vec!["application/pdf".into()],
            ..Default::default()
        };
        let visible_pdf = Entry {
            id: "viewer.desktop".into(),
            name: "Viewer".into(),
            raw_exec: "viewer %U".into(),
            mime_types: vec!["application/pdf".into()],
            ..Default::default()
        };
        let entries = vec![
            chrome_local,
            chrome_stock,
            okular_md,
            okular_txt,
            gnome_only,
            visible_pdf,
        ];

        let pdf_default_chrome = handlers_for_mime(
            &entries,
            &db,
            "application/pdf",
            Some("google-chrome.desktop"),
        );
        let rec_ids: Vec<_> = pdf_default_chrome
            .recommended
            .iter()
            .map(|(e, d)| (e.id.as_str(), *d))
            .collect();
        assert_eq!(
            rec_ids,
            vec![("google-chrome.desktop", true), ("viewer.desktop", false)]
        );
        assert!(pdf_default_chrome.others.is_empty());

        let pdf_default_gnome =
            handlers_for_mime(&entries, &db, "application/pdf", Some("gnome-pdf.desktop"));
        let rec_ids: Vec<_> = pdf_default_gnome
            .recommended
            .iter()
            .map(|(e, d)| (e.id.as_str(), *d))
            .collect();
        assert_eq!(
            rec_ids,
            vec![
                ("gnome-pdf.desktop", true),
                ("com.google.Chrome.desktop", false),
                ("viewer.desktop", false),
            ]
        );

        let md_list = handlers_for_mime(&entries, &db, "text/markdown", None);
        let rec_ids: Vec<_> = md_list
            .recommended
            .iter()
            .map(|(e, _)| e.id.as_str())
            .collect();
        assert_eq!(rec_ids, vec!["okularApplication_md.desktop"]);
    }

    #[test]
    fn mime_db_and_handlers_order_default_direct_inherited_others() {
        let root = std::env::temp_dir().join(format!("cc-mimedb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let hi = root.join("hi");
        let lo = root.join("lo");
        std::fs::create_dir_all(hi.join("mime")).unwrap();
        std::fs::create_dir_all(lo.join("mime")).unwrap();
        std::fs::write(
            hi.join("mime/aliases"),
            "application/x-custom text/custom-a\n",
        )
        .unwrap();
        std::fs::write(
            lo.join("mime/aliases"),
            "application/x-custom text/custom-b\napplication/pkcs12 application/x-pkcs12\napplication/x-pkcs12 application/pkcs12\napplication/x-pdf application/pdf\n",
        )
        .unwrap();
        std::fs::write(
            lo.join("mime/subclasses"),
            "text/markdown text/plain\ntext/plain application/octet-stream\n",
        )
        .unwrap();

        let db = MimeDb::load(&[hi, lo]);
        let (da, _) = db.match_sets("text/custom-a");
        assert!(da.contains(&"application/x-custom".to_string()));
        let (db_set, _) = db.match_sets("text/custom-b");
        assert!(!db_set.contains(&"application/x-custom".to_string()));
        let (pk, _) = db.match_sets("application/pkcs12");
        assert_eq!(pk, vec!["application/pkcs12"]);
        let (md_d, md_i) = db.match_sets("text/markdown");
        assert_eq!(md_d, vec!["text/markdown"]);
        assert!(md_i.contains(&"text/plain".to_string()));
        assert!(!md_i.contains(&"application/octet-stream".to_string()));

        let entries = vec![
            Entry {
                id: "def.desktop".into(),
                name: "Default App".into(),
                no_display: true,
                mime_types: vec!["text/markdown".into()],
                ..Default::default()
            },
            Entry {
                id: "direct.desktop".into(),
                name: "Direct App".into(),
                mime_types: vec!["text/markdown".into()],
                ..Default::default()
            },
            Entry {
                id: "editor.desktop".into(),
                name: "Editor".into(),
                mime_types: vec!["text/plain".into()],
                ..Default::default()
            },
            Entry {
                id: "other.desktop".into(),
                name: "Other Visible".into(),
                ..Default::default()
            },
            Entry {
                id: "hidden.desktop".into(),
                name: "Hidden Helper".into(),
                no_display: true,
                ..Default::default()
            },
        ];
        let list = handlers_for_mime(&entries, &db, "text/markdown", Some("def.desktop"));
        let rec: Vec<_> = list
            .recommended
            .iter()
            .map(|(e, d)| (e.id.as_str(), *d))
            .collect();
        assert_eq!(
            rec,
            vec![
                ("def.desktop", true),
                ("direct.desktop", false),
                ("editor.desktop", false),
            ]
        );
        let oth: Vec<_> = list.others.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(oth, vec!["other.desktop"]);
        let _ = std::fs::remove_dir_all(root);
    }
}
