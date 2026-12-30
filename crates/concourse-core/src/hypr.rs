//! Hyprland: keybinds (`hyprctl binds -j` and the Lua config that made
//! them) and windows (`hyprctl clients -j`).
//!
//! Under the Lua config `hyprctl binds` shows a bind's description and keys
//! but not what it runs ("HL.Dispatcher(exec_cmd) 13"). The config does
//! show it: `hl.bind(keys, hl.dsp.exec_cmd("..."), { description = "..." })`.
//! [`lua_binds`] reads those calls, and a bind whose dispatcher is plain
//! literals (no variables) can be run with `hyprctl dispatch '<expr>'`.

use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct RawBind {
    pub modmask: u32,
    pub key: String,
    pub keycode: u32,
    pub description: String,
    pub has_description: bool,
    pub mouse: bool,
    pub release: bool,
    pub submap: String,
    /// The command that does what the bind does, where the compositor's
    /// config says it (niri).
    pub argv: Option<Vec<String>>,
}

impl From<bar_anchor::Bind> for RawBind {
    fn from(b: bar_anchor::Bind) -> RawBind {
        RawBind {
            modmask: b.modmask,
            key: b.key,
            keycode: b.keycode,
            description: b.description,
            has_description: b.has_description,
            mouse: b.mouse,
            release: b.release,
            submap: b.submap,
            argv: b.argv,
        }
    }
}

/// The compositor's binds worth a row, or why there are none.
pub fn read_binds() -> Result<Vec<Bind>, bar_anchor::wm::Error> {
    let mut lua = BTreeMap::new();
    let raw: Vec<RawBind> = bar_anchor::binds()?
        .into_iter()
        .map(|mut b| {
            if let Some(expr) = b.lua_dispatch.take() {
                lua.insert(b.description.clone(), expr);
            }
            b.into()
        })
        .collect();
    Ok(binds(&raw, &lua))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bind {
    /// "Screenshot a region".
    pub title: String,
    /// "capture snip print screen": the words after the "·".
    pub tags: String,
    pub description: String,
    /// Keycaps: ["Super", "P"].
    pub keys: Vec<String>,
    /// The Lua dispatcher to run it, when the config says it plainly.
    pub dispatch: Option<String>,
    /// The command to run it, on a compositor that says one.
    pub argv: Option<Vec<String>>,
}

/// The binds worth a row: described, not mouse drags, not a key's release
/// half, not in a submap. Each description once (the first keys).
pub fn binds(raw: &[RawBind], lua: &BTreeMap<String, String>) -> Vec<Bind> {
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for b in raw {
        if !b.has_description
            || b.description.is_empty()
            || b.mouse
            || b.release
            || !b.submap.is_empty()
        {
            continue;
        }
        if !seen.insert(b.description.as_str()) {
            continue;
        }
        let (title, tags) = match b.description.split_once('·') {
            Some((t, g)) => (t.trim().to_string(), g.trim().to_string()),
            None => (b.description.trim().to_string(), String::new()),
        };
        out.push(Bind {
            title,
            tags,
            keys: keycaps(b.modmask, &b.key, b.keycode),
            dispatch: lua.get(&b.description).cloned(),
            argv: b.argv.clone(),
            description: b.description.clone(),
        });
    }
    out
}

/// Hyprland's modifier bits, in the order people say them.
const MODS: &[(u32, &str)] = &[(64, "Super"), (4, "Ctrl"), (8, "Alt"), (1, "Shift")];

pub fn keycaps(modmask: u32, key: &str, keycode: u32) -> Vec<String> {
    let mut out: Vec<String> = MODS
        .iter()
        .filter(|(bit, _)| modmask & bit != 0)
        .map(|(_, n)| n.to_string())
        .collect();
    let k = if key.is_empty() && keycode != 0 {
        format!("code {keycode}")
    } else {
        pretty_key(key)
    };
    out.push(k);
    out
}

fn pretty_key(k: &str) -> String {
    if let Some(code) = k.strip_prefix("code:") {
        return format!("code {code}");
    }
    match k {
        "Return" => "Enter".into(),
        "Slash" | "slash" => "/".into(),
        "bracketright" => "]".into(),
        "bracketleft" => "[".into(),
        "Equal" | "equal" => "=".into(),
        "minus" | "Minus" => "-".into(),
        "Space" | "space" => "Space".into(),
        "Escape" => "Esc".into(),
        "Tab" => "Tab".into(),
        "XF86AudioRaiseVolume" => "Vol+".into(),
        "XF86AudioLowerVolume" => "Vol-".into(),
        "XF86AudioMute" => "Mute".into(),
        "XF86AudioMicMute" => "Mic mute".into(),
        "XF86AudioPlay" => "Play".into(),
        "XF86AudioNext" => "Next".into(),
        "XF86AudioPrev" => "Prev".into(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => k.to_string(),
    }
}

/// Description to dispatcher expression, for every `hl.bind(...)` call in
/// `source` whose description is a string literal and whose dispatcher
/// uses no variables.
pub fn lua_binds(source: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut rest = source;
    while let Some(i) = rest.find("hl.bind(") {
        let after = &rest[i + "hl.bind(".len()..];
        // Skip commented-out lines.
        let line_start = rest[..i].rfind('\n').map_or(0, |n| n + 1);
        let commented = rest[line_start..i].contains("--");
        let Some((args, used)) = call_args(after) else {
            break;
        };
        rest = &after[used..];
        if commented || args.len() < 3 {
            continue;
        }
        let (expr, opts) = (args[1].trim(), args[2].trim());
        let Some(desc) = table_string(opts, "description") else {
            continue;
        };
        if literal_dispatch(expr) {
            out.insert(desc, expr.to_string());
        }
    }
    out
}

/// [`lua_binds`] over every Lua file in `dir` (`~/.config/hypr`).
pub fn read_lua_binds(dir: &std::path::Path) -> BTreeMap<String, String> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "lua"))
        .collect();
    files.sort();
    files
        .iter()
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .flat_map(|src| lua_binds(&src))
        .collect()
}

/// The keys that open the mixed box: "Super+D".
pub fn launcher_keys(binds: &[Bind]) -> Option<String> {
    binds
        .iter()
        .find(|b| {
            if let Some(argv) = &b.argv {
                return opens_box(argv.iter().map(String::as_str));
            }
            let Some(line) = b
                .dispatch
                .as_deref()
                .and_then(|d| d.strip_prefix("hl.dsp.exec_cmd("))
                .and_then(|d| d.strip_suffix(')'))
                .and_then(lua_string)
            else {
                return false;
            };
            opens_box(line.split_whitespace())
        })
        .map(|b| b.keys.join("+"))
}

/// Whether a command line opens the mixed box and nothing more.
fn opens_box<'a>(mut words: impl Iterator<Item = &'a str>) -> bool {
    let prog = words.next().unwrap_or_default();
    prog.rsplit('/').next() == Some("concourse")
        && words.all(|w| matches!(w, "toggle" | "open" | "all"))
}

/// The top-level arguments of a call, from just after its `(`; and how
/// many bytes that took, through the `)`.
fn call_args(s: &str) -> Option<(Vec<String>, usize)> {
    let mut depth = 0;
    let mut args = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut esc = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            cur.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '(' | '{' | '[' => {
                depth += 1;
                cur.push(c);
            }
            ')' | '}' | ']' if depth > 0 => {
                depth -= 1;
                cur.push(c);
            }
            ')' => {
                args.push(cur);
                return Some((args, i + 1));
            }
            ',' if depth == 0 => args.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    None
}

/// `key = "value"` in a table constructor.
fn table_string(table: &str, key: &str) -> Option<String> {
    let mut rest = table;
    while let Some(i) = rest.find(key) {
        let before_ok = rest[..i]
            .chars()
            .last()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        let after = rest[i + key.len()..].trim_start();
        if before_ok && let Some(v) = after.strip_prefix('=') {
            return lua_string(v.trim_start());
        }
        rest = &rest[i + key.len()..];
    }
    None
}

/// A Lua string literal at the start of `s`, only when it is all of the
/// value (no `..` concatenation).
fn lua_string(s: &str) -> Option<String> {
    let q = s.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let mut out = String::new();
    let mut esc = false;
    for (i, c) in s.char_indices().skip(1) {
        if esc {
            out.push(match c {
                'n' => '\n',
                't' => '\t',
                c => c,
            });
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == q {
            let tail = s[i + 1..].trim_start();
            if tail.is_empty() || tail.starts_with(',') || tail.starts_with('}') {
                return Some(out);
            }
            return None;
        } else {
            out.push(c);
        }
    }
    None
}

/// Whether a dispatcher expression is `hl.dsp...(...)` over literals only:
/// strings, numbers, booleans and tables with named keys.
pub fn literal_dispatch(expr: &str) -> bool {
    if !expr.starts_with("hl.dsp.") {
        return false;
    }
    // Drop strings, then every identifier must be the hl.dsp chain, a table
    // key (followed by `=`) or a boolean.
    let mut bare = String::new();
    let mut quote: Option<char> = None;
    let mut esc = false;
    for c in expr.chars() {
        if let Some(q) = quote {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == q {
                quote = None;
                bare.push('S');
                bare.push(' ');
            }
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
        } else {
            bare.push(c);
        }
    }
    if quote.is_some() || bare.contains("..") {
        return false;
    }
    let chain_end = bare.find('(').unwrap_or(bare.len());
    let (chain, rest) = bare.split_at(chain_end);
    if !chain
        .split('.')
        .all(|p| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || c == '_'))
    {
        return false;
    }
    let cs: Vec<char> = rest.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        if cs[i].is_alphabetic() || cs[i] == '_' {
            let start = i;
            while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_') {
                i += 1;
            }
            let word: String = cs[start..i].iter().collect();
            let next = cs[i..].iter().find(|c| !c.is_whitespace());
            let is_key = next == Some(&'=');
            if !(is_key || word == "S" || word == "true" || word == "false") {
                return false;
            }
        } else {
            i += 1;
        }
    }
    true
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Workspace {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Client {
    pub address: String,
    pub mapped: bool,
    pub hidden: bool,
    pub workspace: Workspace,
    pub class: String,
    pub title: String,
    pub initial_class: String,
    pub pid: i64,
    #[serde(rename = "focusHistoryID")]
    pub focus_history_id: i64,
}

/// The windows worth switching to, most recently focused first.
pub fn windows(mut clients: Vec<Client>) -> Vec<Client> {
    clients.retain(|c| c.mapped && !c.hidden && !c.address.is_empty() && c.workspace.id > 0);
    clients.sort_by_key(|c| c.focus_history_id);
    clients
}

/// `hl.dsp.focus({ window = "address:0x..." })`.
pub fn focus_expr(address: &str) -> String {
    format!(
        "hl.dsp.focus({{ window = \"address:{}\" }})",
        clean_address(address)
    )
}

pub fn close_expr(address: &str) -> String {
    format!(
        "hl.dsp.window.close({{ window = \"address:{}\" }})",
        clean_address(address)
    )
}

pub fn bring_expr(address: &str, workspace: i64) -> String {
    format!(
        "hl.dsp.window.move({{ window = \"address:{}\", workspace = {workspace}, follow = true }})",
        clean_address(address)
    )
}

fn clean_address(a: &str) -> String {
    a.chars()
        .filter(|c| c.is_ascii_hexdigit() || *c == 'x')
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LUA: &str = r#"
local mod = "SUPER"
hl.bind(mod .. " + P", hl.dsp.exec_cmd("~/.config/hypr/scripts/screenshot.sh"), { description = "Screenshot a region · capture snip print screen" })
hl.bind(mod .. " + Q", hl.dsp.window.close(), { description = "Close window · quit" })              -- graceful
hl.bind(mod .. " + F", hl.dsp.window.fullscreen({ mode = "fullscreen", action = "toggle" }), { description = "Fullscreen · maximize" })
for i = 1, 10 do
  hl.bind(mod .. " + " .. key, hl.dsp.focus({ workspace = i }), { description = "Go to workspace " .. i .. " · switch desktop" })
end
hl.bind("XF86AudioRaiseVolume", hl.dsp.exec_cmd("swayosd-client --output-volume +5"), { repeating = true, description = "Volume up · sound" })
-- hl.bind(mod .. " + Z", hl.dsp.exec_cmd("zoom"), { description = "Old" })
hl.bind(mod .. " + X", hl.dsp.exec_cmd("a" .. b), { description = "Joined" })
"#;

    #[test]
    fn reads_literal_binds_from_lua() {
        let m = lua_binds(LUA);
        assert_eq!(
            m.get("Screenshot a region · capture snip print screen")
                .map(String::as_str),
            Some("hl.dsp.exec_cmd(\"~/.config/hypr/scripts/screenshot.sh\")")
        );
        assert_eq!(
            m.get("Close window · quit").map(String::as_str),
            Some("hl.dsp.window.close()")
        );
        assert!(m.contains_key("Fullscreen · maximize"));
        assert!(m.contains_key("Volume up · sound"));
        assert!(!m.contains_key("Old"));
        assert!(!m.contains_key("Joined"));
        assert_eq!(m.len(), 4);
    }

    #[test]
    fn finds_the_launcher_keys() {
        let bind = |keys: &[&str], cmd: &str| Bind {
            title: String::new(),
            tags: String::new(),
            description: String::new(),
            keys: keys.iter().map(|k| k.to_string()).collect(),
            dispatch: Some(format!("hl.dsp.exec_cmd(\"{cmd}\")")),
            argv: None,
        };
        let clip = bind(&["Super", "Alt", "V"], "~/.local/bin/concourse clip");
        let all = bind(&["Super", "D"], "~/.local/bin/concourse");
        assert_eq!(launcher_keys(std::slice::from_ref(&clip)), None);
        assert_eq!(launcher_keys(&[clip, all]).as_deref(), Some("Super+D"));
        let other = bind(&["Super", "D"], "walker");
        assert_eq!(launcher_keys(&[other]), None);
        let niri = |keys: &[&str], argv: &[&str]| Bind {
            dispatch: None,
            argv: Some(argv.iter().map(|a| a.to_string()).collect()),
            ..bind(keys, "")
        };
        let files = niri(&["Super", "V"], &["concourse", "files"]);
        let all = niri(&["Super", "D"], &["concourse"]);
        assert_eq!(launcher_keys(&[files, all]).as_deref(), Some("Super+D"));
    }

    #[test]
    fn literal_check() {
        assert!(literal_dispatch("hl.dsp.layout(\"focus l\")"));
        assert!(literal_dispatch(
            "hl.dsp.window.move({ workspace = 3, follow = true })"
        ));
        assert!(!literal_dispatch("hl.dsp.focus({ workspace = i })"));
        assert!(!literal_dispatch("hl.dsp.exec_cmd(cmd)"));
        assert!(!literal_dispatch("os.execute(\"x\")"));
    }

    #[test]
    fn binds_from_hyprctl() {
        let raw: Vec<RawBind> = serde_json::from_str(
            r#"[
            {"modmask":64,"key":"P","keycode":0,"description":"Screenshot a region · capture snip print screen","has_description":true,"mouse":false,"release":false,"submap":""},
            {"modmask":64,"key":"mouse:272","description":"Drag window · move mouse","has_description":true,"mouse":true},
            {"modmask":0,"key":"code:191","description":"Dictation, release · voice","has_description":true,"release":true},
            {"modmask":65,"key":"1","description":"Move window to workspace 1 · send","has_description":true},
            {"modmask":0,"key":"","description":"","has_description":false}
        ]"#,
        )
        .unwrap();
        let b = binds(&raw, &lua_binds(LUA));
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].title, "Screenshot a region");
        assert_eq!(b[0].tags, "capture snip print screen");
        assert_eq!(b[0].keys, vec!["Super", "P"]);
        assert!(b[0].dispatch.is_some());
        assert_eq!(b[1].keys, vec!["Super", "Shift", "1"]);
        assert!(b[1].dispatch.is_none());
    }

    #[test]
    fn windows_by_focus() {
        let c: Vec<Client> = serde_json::from_str(
            r#"[
            {"address":"0xa","mapped":true,"hidden":false,"workspace":{"id":2,"name":"2"},"class":"slack","title":"Slack","focusHistoryID":2},
            {"address":"0xb","mapped":true,"hidden":false,"workspace":{"id":1,"name":"1"},"class":"kitty","title":"kitty","focusHistoryID":0},
            {"address":"0xc","mapped":true,"hidden":false,"workspace":{"id":-98,"name":"special:x"},"class":"x","title":"x","focusHistoryID":1}
        ]"#,
        )
        .unwrap();
        let w = windows(c);
        let classes: Vec<_> = w.iter().map(|c| c.class.as_str()).collect();
        assert_eq!(classes, vec!["kitty", "slack"]);
        assert_eq!(
            focus_expr("0xb; rm"),
            "hl.dsp.focus({ window = \"address:0xb\" })"
        );
    }
}
