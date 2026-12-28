//! Clipboard history on disk: `index.json` with one entry per thing copied,
//! newest first, and the bytes in `blobs/<hash>.txt` or `.png`. Writers take
//! a lock on `lock` first, so the watcher and the box never lose each
//! other's changes.
//!
//! What a password manager marks secret (`x-kde-passwordManagerHint`, which
//! wl-paste reports as `CLIPBOARD_STATE=sensitive`) is never stored. Text
//! that looks like a token or a private key is stored with an expiry.

use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Image,
}

/// What a clipboard entry holds, for icons, filters and the preview pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipKind {
    Image,
    Url,
    Color(u8, u8, u8),
    Secret,
    Code,
    Text,
}

/// Filter pills above the clipboard list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipFilter {
    #[default]
    All,
    Images,
    Links,
    Pinned,
}

impl ClipFilter {
    pub fn matches(self, e: &Entry) -> bool {
        match self {
            ClipFilter::All => true,
            ClipFilter::Images => e.kind == Kind::Image,
            ClipFilter::Links => classify(e, None) == ClipKind::Url,
            ClipFilter::Pinned => e.pinned,
        }
    }
}

/// Parses a `#RGB` or `#RRGGBB` hex color string.
pub fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let hex = s.trim().strip_prefix('#')?;
    match hex.len() {
        3 if hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
            let mut it = hex.chars().map(|c| c.to_digit(16).unwrap() as u8);
            let r = it.next()?;
            let g = it.next()?;
            let b = it.next()?;
            Some((r * 17, g * 17, b * 17))
        }
        6 if hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some((r, g, b))
        }
        _ => None,
    }
}

/// Classifies an entry using its metadata and optional full text.
pub fn classify(e: &Entry, full_text: Option<&str>) -> ClipKind {
    if e.kind == Kind::Image {
        return ClipKind::Image;
    }
    if e.expires.is_some() {
        return ClipKind::Secret;
    }
    let body = full_text.unwrap_or(&e.preview);
    let trimmed = body.trim();
    if let Some((r, g, b)) = parse_hex_color(trimmed) {
        return ClipKind::Color(r, g, b);
    }
    if (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        && !trimmed.contains(char::is_whitespace)
    {
        return ClipKind::Url;
    }
    if body.contains('\n')
        || trimmed.contains("::")
        || trimmed.contains("=>")
        || trimmed.starts_with("#!/")
        || ["fn ", "SELECT ", "curl ", "git ", "cargo "]
            .iter()
            .any(|p| trimmed.starts_with(p))
    {
        return ClipKind::Code;
    }
    ClipKind::Text
}

/// Converts RGB (0..=255) to HSL (hue 0..=360, sat 0..=100, light 0..=100).
pub fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (u16, u8, u8) {
    let rf = r as f64 / 255.0;
    let gf = g as f64 / 255.0;
    let bf = b as f64 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) / 2.0;
    let d = max - min;
    let (h, s) = if d == 0.0 {
        (0.0, 0.0)
    } else {
        let s = d / (1.0 - (2.0 * l - 1.0).abs());
        let h = if (max - rf).abs() < f64::EPSILON {
            60.0 * (((gf - bf) / d).rem_euclid(6.0))
        } else if (max - gf).abs() < f64::EPSILON {
            60.0 * (((bf - rf) / d) + 2.0)
        } else {
            60.0 * (((rf - gf) / d) + 4.0)
        };
        (h, s)
    };
    (
        h.round() as u16,
        (s * 100.0).round() as u8,
        (l * 100.0).round() as u8,
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub hash: String,
    pub kind: Kind,
    /// The first line or so, for the row.
    pub preview: String,
    pub bytes: u64,
    /// When it was last copied (seconds).
    pub at: f64,
    /// The window it was copied from, when known (`kitty`).
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub pinned: bool,
    /// Forgotten after this time (a token).
    #[serde(default)]
    pub expires: Option<f64>,
    /// An image's size in pixels.
    #[serde(default)]
    pub dims: Option<(u32, u32)>,
}

pub struct Store {
    dir: PathBuf,
}

/// What the watcher hands over.
pub struct Copied<'a> {
    pub data: &'a [u8],
    pub from: &'a str,
    pub at: f64,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Store {
        Store { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn index(&self) -> PathBuf {
        self.dir.join("index.json")
    }

    pub fn blob(&self, e: &Entry) -> PathBuf {
        let ext = match e.kind {
            Kind::Text => "txt",
            Kind::Image => "png",
        };
        self.dir.join("blobs").join(format!("{}.{ext}", e.hash))
    }

    fn lock(&self) -> std::io::Result<File> {
        let lock_path = self.dir.join("lock");
        let f = match OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(self.dir.join("blobs"))?;
                OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(&lock_path)?
            }
            Err(e) => return Err(e),
        };
        f.lock()?;
        Ok(f)
    }

    fn try_read_raw(&self) -> Result<Vec<Entry>, ()> {
        match std::fs::read(self.index()) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| ()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(_) => Err(()),
        }
    }

    fn read_for_write(&self) -> std::io::Result<Vec<Entry>> {
        self.try_read_raw().map_err(|()| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "corrupt clipboard index")
        })
    }

    fn read_raw(&self) -> Vec<Entry> {
        self.try_read_raw().unwrap_or_default()
    }

    pub fn index_mtime(&self) -> Option<std::time::SystemTime> {
        std::fs::metadata(self.index()).ok()?.modified().ok()
    }

    /// Returns `(active_count, earliest_expiry)` without rewriting disk.
    pub fn summary(&self, now: f64) -> (usize, Option<f64>) {
        #[derive(Deserialize)]
        struct ExpiryOnly {
            #[serde(default)]
            expires: Option<f64>,
        }
        let entries: Vec<ExpiryOnly> = std::fs::read(self.index())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut active = 0usize;
        let mut next_expiry: Option<f64> = None;
        for e in entries {
            if e.expires.is_none_or(|t| t > now) {
                active += 1;
            }
            if let Some(t) = e.expires {
                next_expiry = Some(match next_expiry {
                    Some(b) => b.min(t),
                    None => t,
                });
            }
        }
        (active, next_expiry)
    }

    /// The entries, newest first, without the expired ones.
    pub fn list(&self, now: f64) -> Vec<Entry> {
        let mut v = self.read_raw();
        v.retain(|e| e.expires.is_none_or(|t| t > now));
        v
    }

    fn write(&self, entries: &[Entry]) -> std::io::Result<()> {
        use std::io::{BufWriter, Write};
        let tmp = self.dir.join("index.json.tmp");
        let f = File::create(&tmp)?;
        let mut w = BufWriter::with_capacity(16 * 1024, f);
        serde_json::to_writer(&mut w, entries)?;
        w.flush()?;
        drop(w);
        std::fs::rename(tmp, self.index())
    }

    pub fn text(&self, e: &Entry) -> Option<String> {
        std::fs::read_to_string(self.blob(e)).ok()
    }

    /// Reads at most `max_bytes` from a text blob for search indexing.
    pub fn excerpt(&self, e: &Entry, max_bytes: usize) -> Option<String> {
        use std::io::Read;
        let f = File::open(self.blob(e)).ok()?;
        let cap = (e.bytes as usize).min(max_bytes);
        let mut buf = Vec::with_capacity(cap);
        f.take(max_bytes as u64).read_to_end(&mut buf).ok()?;
        Some(match String::from_utf8(buf) {
            Ok(s) => s,
            Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
        })
    }

    /// Stores what was copied. Returns the entry, or `None` when it was
    /// empty. Copying something already there moves it to the top.
    pub fn add(
        &self,
        c: Copied,
        max_items: usize,
        secret_minutes: u64,
    ) -> std::io::Result<Option<Entry>> {
        let data = c.data;
        if data.iter().all(|b| b.is_ascii_whitespace()) {
            return Ok(None);
        }
        let image = image_kind(data);
        let (kind, preview, dims, expires) = match image {
            Some(dims) => (Kind::Image, String::new(), dims, None),
            None => {
                let trimmed = trim_utf8_ws(data);
                let secret = contains_bytes(trimmed, b"PRIVATE KEY-----")
                    || (trimmed.len() <= 1024 && looks_secret(&String::from_utf8_lossy(trimmed)));
                let expires = secret.then_some(c.at + secret_minutes as f64 * 60.0);
                let mut prev_end = trimmed.len().min(8192);
                if prev_end < trimmed.len() {
                    let min_end = prev_end.saturating_sub(3);
                    while prev_end > min_end && (trimmed[prev_end] & 0xC0) == 0x80 {
                        prev_end -= 1;
                    }
                }
                let prev_text = String::from_utf8_lossy(&trimmed[..prev_end]);
                (
                    Kind::Text,
                    crate::text::one_line(&prev_text, 300),
                    None,
                    expires,
                )
            }
        };
        let hash = hash(data);
        let _lock = self.lock()?;
        let raw = self.read_for_write()?;
        let mut entries = Vec::with_capacity(raw.len() + 1);
        let mut pinned = false;
        for e in raw {
            if e.expires.is_some_and(|t| t <= c.at) {
                continue;
            } else if e.hash == hash {
                pinned |= e.pinned;
            } else {
                entries.push(e);
            }
        }
        let e = Entry {
            hash,
            kind,
            preview,
            bytes: data.len() as u64,
            at: c.at,
            from: c.from.to_string(),
            pinned,
            expires,
            dims,
        };
        let blob = self.blob(&e);
        if !blob.exists() {
            let tmp = blob.with_extension("tmp");
            if let Err(err) = std::fs::write(&tmp, data) {
                if err.kind() == std::io::ErrorKind::NotFound {
                    std::fs::create_dir_all(self.dir.join("blobs"))?;
                    if let Err(e2) = std::fs::write(&tmp, data) {
                        let _ = std::fs::remove_file(&tmp);
                        return Err(e2);
                    }
                } else {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(err);
                }
            }
            if let Err(err) = std::fs::rename(&tmp, &blob) {
                let _ = std::fs::remove_file(&tmp);
                return Err(err);
            }
        }
        entries.insert(0, e.clone());
        self.prune(&mut entries, max_items);
        self.write(&entries)?;
        self.sweep(&entries);
        Ok(Some(e))
    }

    fn prune(&self, entries: &mut Vec<Entry>, max_items: usize) {
        let mut unpinned = 0;
        entries.retain(|e| {
            if e.pinned {
                true
            } else {
                unpinned += 1;
                unpinned <= max_items
            }
        });
    }

    /// Removes blobs no entry names without allocating a `PathBuf` per entry.
    fn sweep(&self, entries: &[Entry]) {
        let keep: std::collections::HashSet<(&str, Kind)> =
            entries.iter().map(|e| (e.hash.as_str(), e.kind)).collect();
        if let Ok(rd) = std::fs::read_dir(self.dir.join("blobs")) {
            for f in rd.flatten() {
                let name = f.file_name();
                let Some(name_s) = name.to_str() else {
                    continue;
                };
                let Some((stem, ext)) = name_s.rsplit_once('.') else {
                    continue;
                };
                let kind = match ext {
                    "txt" => Kind::Text,
                    "png" => Kind::Image,
                    "tmp" => {
                        let _ = std::fs::remove_file(f.path());
                        continue;
                    }
                    _ => continue,
                };
                if !keep.contains(&(stem, kind)) {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        }
    }

    pub fn set_pinned(&self, hash: &str, pinned: Option<bool>, now: f64) -> std::io::Result<bool> {
        let _lock = self.lock()?;
        let mut entries = self.read_for_write()?;
        entries.retain(|e| e.expires.is_none_or(|t| t > now));
        let mut to = false;
        for e in entries.iter_mut().filter(|e| e.hash == hash) {
            e.pinned = pinned.unwrap_or(!e.pinned);
            to = e.pinned;
        }
        self.write(&entries)?;
        self.sweep(&entries);
        Ok(to)
    }

    pub fn forget(&self, hash: &str, now: f64) -> std::io::Result<()> {
        let _lock = self.lock()?;
        let mut entries = self.read_for_write()?;
        entries.retain(|e| e.expires.is_none_or(|t| t > now) && e.hash != hash);
        self.write(&entries)?;
        self.sweep(&entries);
        Ok(())
    }

    /// Forgets everything but the pinned entries.
    pub fn clear(&self, now: f64) -> std::io::Result<usize> {
        let _lock = self.lock()?;
        let mut entries = self.read_for_write()?;
        entries.retain(|e| e.expires.is_none_or(|t| t > now));
        let before = entries.len();
        entries.retain(|e| e.pinned);
        self.write(&entries)?;
        self.sweep(&entries);
        Ok(before - entries.len())
    }

    fn summarize(entries: &[Entry], now: f64) -> (usize, Option<f64>) {
        let mut active = 0usize;
        let mut next_expiry: Option<f64> = None;
        for e in entries {
            if e.expires.is_none_or(|t| t > now) {
                active += 1;
            }
            if let Some(t) = e.expires {
                next_expiry = Some(match next_expiry {
                    Some(b) => b.min(t),
                    None => t,
                });
            }
        }
        (active, next_expiry)
    }

    fn expire_inner(&self, now: f64, always_sweep: bool) -> std::io::Result<(usize, Option<f64>)> {
        if !self.index().exists() && !(always_sweep && self.dir.join("blobs").exists()) {
            return Ok((0, None));
        }
        let _lock = self.lock()?;
        let Ok(raw) = self.try_read_raw() else {
            return Ok((0, None));
        };
        let before = raw.len();
        let mut entries = raw;
        entries.retain(|e| e.expires.is_none_or(|t| t > now));
        let changed = entries.len() != before;
        if changed {
            self.write(&entries)?;
        }
        if changed || always_sweep {
            self.sweep(&entries);
        }
        Ok(Self::summarize(&entries, now))
    }

    /// Drops expired entries, always sweeps orphaned blobs, and returns the
    /// updated `(active_count, earliest_expiry)`. Intended for daemon startup.
    pub fn expire_and_sweep(&self, now: f64) -> std::io::Result<(usize, Option<f64>)> {
        self.expire_inner(now, true)
    }

    /// Drops expired entries and their blobs, returning the updated
    /// `(active_count, earliest_expiry)` without re-parsing `index.json`.
    pub fn expire_summary(&self, now: f64) -> std::io::Result<(usize, Option<f64>)> {
        self.expire_inner(now, false)
    }

    /// Drops expired entries and their blobs (the daemon calls it now and
    /// then, so a token's bytes leave the disk on time).
    pub fn expire(&self, now: f64) -> std::io::Result<()> {
        self.expire_summary(now).map(|_| ())
    }
}

fn trim_utf8_ws(mut s: &[u8]) -> &[u8] {
    while let Some(&b) = s.first() {
        if b.is_ascii_whitespace() {
            s = &s[1..];
        } else if b >= 0x80 {
            let chunk = &s[..s.len().min(4)];
            let valid_len = match std::str::from_utf8(chunk) {
                Ok(t) => t.len(),
                Err(e) => e.valid_up_to(),
            };
            let Some(c) = std::str::from_utf8(&chunk[..valid_len])
                .ok()
                .and_then(|t| t.chars().next())
            else {
                break;
            };
            if c.is_whitespace() {
                s = &s[c.len_utf8()..];
            } else {
                break;
            }
        } else {
            break;
        }
    }
    while let Some(&b) = s.last() {
        if b.is_ascii_whitespace() {
            s = &s[..s.len() - 1];
        } else if b >= 0x80 {
            let mut start = s.len() - 1;
            let min_start = s.len().saturating_sub(4);
            while start > min_start && (s[start] & 0xC0) == 0x80 {
                start -= 1;
            }
            let Some(c) = std::str::from_utf8(&s[start..])
                .ok()
                .and_then(|t| t.chars().next_back())
            else {
                break;
            };
            if c.is_whitespace() {
                s = &s[..s.len() - c.len_utf8()];
            } else {
                break;
            }
        } else {
            break;
        }
    }
    s
}

fn contains_bytes(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    let first = needle[0];
    let tail = &needle[1..];
    let end = hay.len() - needle.len();
    let mut i = 0;
    while i <= end {
        if hay[i] == first && hay[i + 1..i + needle.len()] == *tail {
            return true;
        }
        i += 1;
    }
    false
}

/// A short content hash (FNV-1a, 64 bit): names blobs and finds repeats.
pub fn hash(data: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in data {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}{:x}", data.len())
}

/// A PNG's size, or (0, 0) for a JPEG/GIF/WebP: `None` when it is not an
/// image at all.
pub fn image_kind(d: &[u8]) -> Option<Option<(u32, u32)>> {
    if d.starts_with(b"\x89PNG\r\n\x1a\n") && d.len() >= 24 {
        let w = u32::from_be_bytes([d[16], d[17], d[18], d[19]]);
        let h = u32::from_be_bytes([d[20], d[21], d[22], d[23]]);
        return Some(Some((w, h)));
    }
    if d.starts_with(&[0xff, 0xd8, 0xff])
        || d.starts_with(b"GIF8")
        || (d.starts_with(b"RIFF") && d.get(8..12) == Some(b"WEBP"))
    {
        return Some(None);
    }
    None
}

/// Whether copied text looks like a secret: a known token shape, a private
/// key, or one long unbroken run of mixed letters and digits.
pub fn looks_secret(text: &str) -> bool {
    let t = text.trim();
    if t.contains("PRIVATE KEY-----") {
        return true;
    }
    if t.len() < 20 || t.len() > 400 || t.contains(char::is_whitespace) {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "ghp_",
        "gho_",
        "ghs_",
        "ghu_",
        "github_pat_",
        "glpat-",
        "sk-",
        "sk_live_",
        "rk_live_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xapp-",
        "AKIA",
        "ASIA",
        "AIza",
        "ya29.",
        "eyJ",
        "npm_",
        "pypi-",
        "hf_",
        "dop_v1_",
        "SG.",
    ];
    if PREFIXES.iter().any(|p| t.starts_with(p)) {
        return true;
    }
    if t.contains("://") || t.contains('/') && t.matches('/').count() > 1 {
        return false;
    }
    let mut lower = 0usize;
    let mut upper = 0usize;
    let mut digit = 0usize;
    let mut other = 0usize;
    for b in t.bytes() {
        if b.is_ascii_lowercase() {
            lower += 1;
        } else if b.is_ascii_uppercase() {
            upper += 1;
        } else if b.is_ascii_digit() {
            digit += 1;
        } else if (b & 0xC0) != 0x80 {
            other += 1;
        }
    }
    let classes = usize::from(lower > 0) + usize::from(upper > 0) + usize::from(digit > 0);
    // Long, dense, mixed: a random key, not a word or a path.
    t.len() >= 24 && classes == 3 && other * 4 <= t.len() && digit * 10 >= t.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (Store, PathBuf) {
        let d = std::env::temp_dir().join(format!(
            "cc-clip-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        (Store::new(&d), d)
    }

    #[test]
    fn adds_moves_repeats_and_prunes() {
        let (s, d) = store();
        for (i, t) in ["one", "two", "three", "two"].iter().enumerate() {
            s.add(
                Copied {
                    data: t.as_bytes(),
                    from: "kitty",
                    at: i as f64,
                },
                2,
                10,
            )
            .unwrap();
        }
        let l = s.list(10.0);
        let previews: Vec<_> = l.iter().map(|e| e.preview.as_str()).collect();
        assert_eq!(previews, vec!["two", "three"]);
        assert_eq!(s.text(&l[0]).as_deref(), Some("two"));
        // "one" was pruned, and its blob swept.
        assert_eq!(std::fs::read_dir(d.join("blobs")).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn pinned_survive_pruning_and_clear() {
        let (s, d) = store();
        let e = s
            .add(
                Copied {
                    data: b"keep me",
                    from: "",
                    at: 0.0,
                },
                1,
                10,
            )
            .unwrap()
            .unwrap();
        s.set_pinned(&e.hash, Some(true), 0.0).unwrap();
        s.add(
            Copied {
                data: b"a",
                from: "",
                at: 1.0,
            },
            1,
            10,
        )
        .unwrap();
        s.add(
            Copied {
                data: b"b",
                from: "",
                at: 2.0,
            },
            1,
            10,
        )
        .unwrap();
        let previews: Vec<_> = s.list(3.0).iter().map(|e| e.preview.clone()).collect();
        assert_eq!(previews, vec!["b", "keep me"]);
        assert_eq!(s.clear(3.0).unwrap(), 1);
        assert_eq!(s.list(3.0).len(), 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn tokens_expire() {
        let (s, d) = store();
        let token = b"ghp_a1B2c3D4e5F6g7H8i9J0kLmNoPqRsTuV";
        s.add(
            Copied {
                data: token,
                from: "",
                at: 0.0,
            },
            10,
            10,
        )
        .unwrap();
        assert_eq!(s.list(599.0).len(), 1);
        assert_eq!(s.list(601.0).len(), 0);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn expire_skips_rewrite_when_nothing_expired() {
        let (s, d) = store();
        // No index file at all: expire is a no-op and creates nothing.
        s.expire(100.0).unwrap();
        assert!(!d.join("index.json").exists());

        s.add(
            Copied {
                data: b"plain text",
                from: "",
                at: 0.0,
            },
            10,
            10,
        )
        .unwrap();
        s.add(
            Copied {
                data: b"ghp_a1B2c3D4e5F6g7H8i9J0kLmNoPqRsTuV",
                from: "",
                at: 0.0,
            },
            10,
            10,
        )
        .unwrap();
        let idx = d.join("index.json");
        let old_time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        std::fs::File::options()
            .write(true)
            .open(&idx)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        assert_eq!(s.summary(500.0), (2, Some(600.0)));
        // Before expiry: file mtime stays untouched.
        s.expire(500.0).unwrap();
        assert_eq!(
            std::fs::metadata(&idx).unwrap().modified().unwrap(),
            old_time
        );
        // After expiry: expired entry is removed and summary clears.
        s.expire(601.0).unwrap();
        assert_eq!(s.summary(601.0), (1, None));
        assert_eq!(std::fs::read_dir(d.join("blobs")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn images_are_images() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(1280u32.to_be_bytes());
        png.extend(720u32.to_be_bytes());
        assert_eq!(image_kind(&png), Some(Some((1280, 720))));
        assert_eq!(image_kind(b"hello"), None);
    }

    #[test]
    fn what_looks_secret() {
        assert!(looks_secret("ghp_abcdefghijklmnopqrstuvwxyz0123456789"));
        assert!(looks_secret("sk-proj-Abc123Def456Ghi789"));
        assert!(looks_secret("q8Fz2LmP0xR7tYv3Wn9KbC5d"));
        assert!(looks_secret("Ab1Ab1Ab1Ab1Ab1Ab1éééé"));
        assert!(looks_secret("-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n"));
        assert!(!looks_secret("yard run kepler452b-deploy --at 18:00"));
        assert!(!looks_secret("https://itch.io/dashboard/game/build-412"));
        assert!(!looks_secret("/home/nate/Sites/concourse/crates"));
        assert!(!looks_secret("supercalifragilisticexpialidocious"));
        assert!(!looks_secret("4dde6af"));
        assert!(!looks_secret("0003a838-703f-4970-92ef-4d751f1d2b22"));
    }

    #[test]
    fn classifies_colors_urls_code_secrets_and_filters() {
        let mk = |kind, preview: &str, expires, pinned| Entry {
            hash: "h".into(),
            kind,
            preview: preview.into(),
            bytes: preview.len() as u64,
            at: 0.0,
            from: String::new(),
            pinned,
            expires,
            dims: None,
        };
        assert_eq!(parse_hex_color("#88c0d0"), Some((0x88, 0xc0, 0xd0)));
        assert_eq!(parse_hex_color("#f0a"), Some((0xff, 0x00, 0xaa)));
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(rgb_to_hsl(0x88, 0xc0, 0xd0), (193, 43, 67));

        let color = mk(Kind::Text, "#88c0d0", None, true);
        let url = mk(Kind::Text, "https://example.com/a", None, false);
        let secret = mk(Kind::Text, "ghp_xxx", Some(999.0), false);
        let code = mk(Kind::Text, "cargo test --workspace", None, false);
        let text = mk(Kind::Text, "U.FL", None, false);
        let img = mk(Kind::Image, "", None, false);

        assert_eq!(classify(&color, None), ClipKind::Color(0x88, 0xc0, 0xd0));
        assert_eq!(classify(&url, None), ClipKind::Url);
        assert_eq!(classify(&secret, None), ClipKind::Secret);
        assert_eq!(classify(&code, None), ClipKind::Code);
        assert_eq!(classify(&text, None), ClipKind::Text);
        assert_eq!(classify(&img, None), ClipKind::Image);

        assert!(ClipFilter::All.matches(&text));
        assert!(ClipFilter::Images.matches(&img) && !ClipFilter::Images.matches(&url));
        assert!(ClipFilter::Links.matches(&url) && !ClipFilter::Links.matches(&text));
        assert!(ClipFilter::Pinned.matches(&color) && !ClipFilter::Pinned.matches(&url));
    }

    #[test]
    fn set_pinned_sweeps_expired_secret_and_handles_unicode_trim() {
        let (s, d) = store();
        let plain = s
            .add(
                Copied {
                    data: b"plain entry",
                    from: "",
                    at: 0.0,
                },
                10,
                10,
            )
            .unwrap()
            .unwrap();
        let secret = s
            .add(
                Copied {
                    data: b"ghp_a1B2c3D4e5F6g7H8i9J0kLmNoPqRsTuV",
                    from: "",
                    at: 0.0,
                },
                10,
                10,
            )
            .unwrap()
            .unwrap();
        assert!(s.blob(&secret).exists());
        // Pinning another item after expiry must sweep the expired secret blob.
        s.set_pinned(&plain.hash, Some(true), 601.0).unwrap();
        assert!(!s.blob(&secret).exists());

        // Non-ASCII whitespace padding > 600 bytes must still detect secrets and preview cleanly.
        let mut padded = "\u{00a0}".repeat(400);
        padded.push_str("ghp_z9Y8x7W6v5U4t3S2r1Q0pOnMlKjIhGfE");
        let padded_e = s
            .add(
                Copied {
                    data: padded.as_bytes(),
                    from: "",
                    at: 700.0,
                },
                10,
                10,
            )
            .unwrap()
            .unwrap();
        assert!(padded_e.expires.is_some());
        assert!(padded_e.preview.starts_with("ghp_"));

        // Over 8 KB of leading whitespace must not yield a blank preview or split UTF-8.
        let mut ws_big = " ".repeat(9000);
        ws_big.push_str("hello café");
        let ws_e = s
            .add(
                Copied {
                    data: ws_big.as_bytes(),
                    from: "",
                    at: 701.0,
                },
                10,
                10,
            )
            .unwrap()
            .unwrap();
        assert_eq!(ws_e.preview, "hello café");

        // Boundary cut inside a multi-byte char must not produce U+FFFD.
        let mut cut = "a".repeat(8191);
        cut.push('é');
        cut.push_str("tail");
        let cut_e = s
            .add(
                Copied {
                    data: cut.as_bytes(),
                    from: "",
                    at: 702.0,
                },
                10,
                10,
            )
            .unwrap()
            .unwrap();
        assert!(!cut_e.preview.contains('\u{fffd}'));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn sweep_removes_tmp_and_preserves_blobs_on_corrupt_index() {
        let d = std::env::temp_dir().join(format!(
            "cc-clip-corrupt-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        let s = Store::new(&d);
        let kept = s
            .add(
                Copied {
                    data: b"keep this pinned entry",
                    from: "",
                    at: 10.0,
                },
                10,
                10,
            )
            .unwrap()
            .unwrap();
        s.set_pinned(&kept.hash, Some(true), 11.0).unwrap();
        let tmp_blob = d.join("blobs/orphan-secret.tmp");
        std::fs::write(&tmp_blob, b"ghp_secret").unwrap();
        s.expire_and_sweep(12.0).unwrap();
        assert!(!tmp_blob.exists());
        assert!(s.blob(&kept).exists());

        std::fs::write(d.join("index.json"), b"{not valid json").unwrap();
        s.expire_and_sweep(13.0).unwrap();
        assert!(s.blob(&kept).exists());
        assert!(
            s.add(
                Copied {
                    data: b"new item while corrupt",
                    from: "",
                    at: 14.0,
                },
                10,
                10,
            )
            .is_err()
        );
        assert!(s.set_pinned(&kept.hash, Some(false), 14.0).is_err());
        assert!(s.forget(&kept.hash, 14.0).is_err());
        assert!(s.clear(14.0).is_err());
        assert!(s.blob(&kept).exists());
        let _ = std::fs::remove_dir_all(d);
    }
}
