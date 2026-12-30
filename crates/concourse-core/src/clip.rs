//! Clipboard history on disk: `index.json` with one entry per thing copied,
//! newest first, and the bytes in `blobs/<hash>.txt` or `.png`. Writers take
//! a lock on `lock` first, so the watcher and the box never lose each
//! other's changes.
//!
//! What a password manager marks secret (`x-kde-passwordManagerHint`, which
//! wl-paste reports as `CLIPBOARD_STATE=sensitive`) is never stored. Text
//! that looks like a token or a private key is stored with an expiry, which
//! pinning it lifts. The folder is the owner's alone.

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
    if e.is_secret() {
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
    /// Looks like a token or key. Stays set on a pinned one, which has no
    /// expiry.
    #[serde(default)]
    pub secret: bool,
    /// An image's size in pixels.
    #[serde(default)]
    pub dims: Option<(u32, u32)>,
}

impl Entry {
    pub fn is_secret(&self) -> bool {
        self.secret || self.expires.is_some()
    }

    /// Not yet expired. A pinned entry never is.
    pub fn alive(&self, now: f64) -> bool {
        self.pinned || self.expires.is_none_or(|t| t > now)
    }

    /// The preview, with a secret's letters hidden.
    pub fn shown(&self) -> String {
        if self.is_secret() {
            mask(&self.preview)
        } else {
            self.preview.clone()
        }
    }
}

/// The first few letters of a secret, enough to tell two apart.
pub fn mask(text: &str) -> String {
    if text.contains("PRIVATE KEY-----") {
        return "Private key".into();
    }
    let n = (text.chars().count() / 5).min(6);
    let mut s: String = text.chars().take(n).collect();
    s.push_str("••••••••");
    s
}

pub struct Store {
    dir: PathBuf,
    secret_minutes: u64,
    max_bytes: u64,
}

/// `path`, made or emptied, readable by its owner only.
fn private_file(path: &Path) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    if std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o777 != mode) {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: u32) {}

/// What the watcher hands over.
pub struct Copied<'a> {
    pub data: &'a [u8],
    /// The window it came from, empty when not known. A copy already in the
    /// history then keeps the one it had.
    pub from: &'a str,
    /// When it was copied, which a slow transfer ends well after.
    pub at: f64,
}

/// The longest a copy's bytes may take to arrive, in seconds.
pub const SLOWEST_COPY: u64 = 60;

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Store {
        let clip = crate::config::Clip::default();
        Store {
            dir: dir.into(),
            secret_minutes: clip.secret_minutes,
            max_bytes: clip.max_mb * 1024 * 1024,
        }
    }

    /// Keeps what `cfg` allows.
    pub fn with(dir: impl Into<PathBuf>, cfg: &crate::config::Clip) -> Store {
        Store {
            dir: dir.into(),
            secret_minutes: cfg.secret_minutes,
            max_bytes: cfg.max_mb.saturating_mul(1024 * 1024),
        }
    }

    fn make_dirs(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(self.dir.join("blobs"))?;
        self.secure();
        Ok(())
    }

    /// Closes the folders to everyone else: older versions left them open.
    pub fn secure(&self) {
        for d in [self.dir.clone(), self.dir.join("blobs")] {
            set_mode(&d, 0o700);
        }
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
                self.make_dirs()?;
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

    fn try_read_raw(&self) -> std::io::Result<Vec<Entry>> {
        match std::fs::read(self.index()) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// The entries, for a caller that holds the lock. An index that does not
    /// parse is made again from the blobs: refusing would stop recording for
    /// good.
    fn read_for_write(&self) -> std::io::Result<Vec<Entry>> {
        match self.try_read_raw() {
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                let entries = self.rebuild();
                eprintln!(
                    "concourse: clipboard index: {e}; made it again from {} entries, pins are lost",
                    entries.len()
                );
                Ok(entries)
            }
            r => r,
        }
    }

    /// What the blobs alone say: everything but pins and where each came from.
    fn rebuild(&self) -> Vec<Entry> {
        let mut out = vec![];
        for f in std::fs::read_dir(self.dir.join("blobs"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = f.path();
            let (Some(stem), Some("txt" | "png")) = (
                path.file_stem().and_then(|s| s.to_str()),
                path.extension().and_then(|s| s.to_str()),
            ) else {
                continue;
            };
            let Ok(data) = std::fs::read(&path) else {
                continue;
            };
            let at = f
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0.0, |d| d.as_secs_f64());
            out.push(describe(stem.into(), &data, "", at, self.secret_minutes));
        }
        out.sort_by(|a, b| b.at.total_cmp(&a.at));
        out
    }

    fn read_raw(&self) -> Vec<Entry> {
        self.try_read_raw().unwrap_or_default()
    }

    pub fn index_mtime(&self) -> Option<std::time::SystemTime> {
        std::fs::metadata(self.index()).ok()?.modified().ok()
    }

    /// Returns `(active_count, earliest_expiry)` without rewriting disk.
    pub fn summary(&self, now: f64) -> (usize, Option<f64>) {
        Self::summarize(&self.read_raw(), now)
    }

    /// The entries, newest first, without the expired ones.
    pub fn list(&self, now: f64) -> Vec<Entry> {
        let mut v = self.read_raw();
        v.retain(|e| e.alive(now));
        v
    }

    fn write(&self, entries: &[Entry]) -> std::io::Result<()> {
        use std::io::{BufWriter, Write};
        let tmp = self.dir.join("index.json.tmp");
        let f = private_file(&tmp)?;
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
    /// empty or neither text nor a picture. Copying something already there
    /// moves it to the top, under what was copied while this one arrived.
    pub fn add(
        &self,
        c: Copied,
        max_items: usize,
        secret_minutes: u64,
    ) -> std::io::Result<Option<Entry>> {
        use std::io::Write;
        let data = c.data;
        if data.iter().all(|b| b.is_ascii_whitespace()) {
            return Ok(None);
        }
        if data.contains(&0) && image_kind(data).is_none() {
            return Ok(None);
        }
        let hash = hash(data);
        let _lock = self.lock()?;
        let raw = self.read_for_write()?;
        let mut entries = Vec::with_capacity(raw.len() + 1);
        let mut pinned = false;
        let mut from = c.from.to_string();
        let mut at = c.at;
        for e in raw {
            if !e.alive(c.at) {
                continue;
            } else if e.hash == hash {
                pinned |= e.pinned;
                if e.at - at <= SLOWEST_COPY as f64 {
                    at = at.max(e.at);
                }
                if from.is_empty() {
                    from = e.from;
                }
            } else {
                entries.push(e);
            }
        }
        let mut e = describe(hash, data, &from, at, secret_minutes);
        if pinned {
            e.pinned = true;
            e.expires = None;
        }
        let blob = self.blob(&e);
        // One of another length is what a power cut left of it.
        if !std::fs::metadata(&blob).is_ok_and(|m| m.len() == data.len() as u64) {
            let tmp = blob.with_extension("tmp");
            let write = || private_file(&tmp).and_then(|mut f| f.write_all(data));
            if let Err(err) = write() {
                if err.kind() == std::io::ErrorKind::NotFound {
                    self.make_dirs()?;
                    if let Err(e2) = write() {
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
        // Only as far down as a slow transfer explains: a clock set back must
        // not bury what is copied next.
        let newer = |x: &&Entry| x.at > e.at && x.at - e.at <= SLOWEST_COPY as f64;
        let place = entries.iter().take_while(newer).count();
        entries.insert(place, e.clone());
        self.prune(&mut entries, max_items);
        self.write(&entries)?;
        self.sweep(&entries);
        Ok(Some(e))
    }

    /// Drops the oldest unpinned entries over either limit. The newest stays
    /// however large it is.
    fn prune(&self, entries: &mut Vec<Entry>, max_items: usize) {
        let (mut unpinned, mut bytes) = (0, 0u64);
        entries.retain(|e| {
            if e.pinned {
                return true;
            }
            unpinned += 1;
            bytes = bytes.saturating_add(e.bytes);
            unpinned <= max_items
                && (unpinned == 1 || self.max_bytes == 0 || bytes <= self.max_bytes)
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

    /// Pinning a secret keeps it until it is unpinned, and then its time
    /// starts again.
    pub fn set_pinned(&self, hash: &str, pinned: Option<bool>, now: f64) -> std::io::Result<bool> {
        let _lock = self.lock()?;
        let mut entries = self.read_for_write()?;
        entries.retain(|e| e.alive(now));
        let mut to = false;
        for e in entries.iter_mut().filter(|e| e.hash == hash) {
            e.secret = e.is_secret();
            e.pinned = pinned.unwrap_or(!e.pinned);
            e.expires = (e.secret && !e.pinned).then_some(now + self.secret_minutes as f64 * 60.0);
            to = e.pinned;
        }
        self.write(&entries)?;
        self.sweep(&entries);
        Ok(to)
    }

    pub fn forget(&self, hash: &str, now: f64) -> std::io::Result<()> {
        let _lock = self.lock()?;
        let mut entries = self.read_for_write()?;
        entries.retain(|e| e.alive(now) && e.hash != hash);
        self.write(&entries)?;
        self.sweep(&entries);
        Ok(())
    }

    /// Forgets everything but the pinned entries.
    pub fn clear(&self, now: f64) -> std::io::Result<usize> {
        let _lock = self.lock()?;
        let mut entries = self.read_for_write()?;
        entries.retain(|e| e.alive(now));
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
            if e.alive(now) {
                active += 1;
            }
            if let Some(t) = e.expires.filter(|_| !e.pinned) {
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
        let broken = self
            .try_read_raw()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::InvalidData);
        let mut entries = self.read_for_write()?;
        let before = entries.len();
        entries.retain(|e| e.alive(now));
        let changed = broken || entries.len() != before;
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

/// The entry for `data`: what it is, its preview, and its expiry when it
/// looks like a secret.
fn describe(hash: String, data: &[u8], from: &str, at: f64, secret_minutes: u64) -> Entry {
    let mut e = Entry {
        hash,
        kind: Kind::Image,
        preview: String::new(),
        bytes: data.len() as u64,
        at,
        from: from.to_string(),
        pinned: false,
        expires: None,
        secret: false,
        dims: None,
    };
    if let Some(dims) = image_kind(data) {
        e.dims = dims;
        return e;
    }
    let trimmed = trim_utf8_ws(data);
    e.kind = Kind::Text;
    e.secret = holds_secret(trimmed);
    e.expires = e.secret.then_some(at + secret_minutes as f64 * 60.0);
    let mut end = trimmed.len().min(8192);
    if end < trimmed.len() {
        let min_end = end.saturating_sub(3);
        while end > min_end && (trimmed[end] & 0xC0) == 0x80 {
            end -= 1;
        }
    }
    e.preview = crate::text::one_line(&String::from_utf8_lossy(&trimmed[..end]), 300);
    e
}

/// Copied text longer than this is not searched for tokens.
const SECRET_SCAN: usize = 16 * 1024;

/// Whether copied bytes hold a private key or a token.
pub fn holds_secret(data: &[u8]) -> bool {
    contains_bytes(data, b"PRIVATE KEY-----")
        || (data.len() <= SECRET_SCAN && looks_secret(&String::from_utf8_lossy(data)))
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

/// An image's MIME type by its first bytes.
pub fn mime_of(d: &[u8]) -> Option<&'static str> {
    if d.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if d.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if d.starts_with(b"GIF8") {
        Some("image/gif")
    } else if d.starts_with(b"RIFF") && d.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if d.starts_with(b"BM")
        && d.len() >= 26
        && matches!(d[14..18], [12 | 40 | 52 | 56 | 64 | 108 | 124, 0, 0, 0])
    {
        Some("image/bmp")
    } else {
        None
    }
}

/// `None` when it is not an image at all; the size inside for a PNG or BMP.
pub fn image_kind(d: &[u8]) -> Option<Option<(u32, u32)>> {
    let mime = mime_of(d)?;
    if mime == "image/png" && d.len() >= 24 {
        let w = u32::from_be_bytes([d[16], d[17], d[18], d[19]]);
        let h = u32::from_be_bytes([d[20], d[21], d[22], d[23]]);
        return Some(Some((w, h)));
    }
    if mime == "image/bmp" && d[14] >= 40 {
        let side = |at: usize| i32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]]);
        // A negative height is a picture stored top down.
        return Some(Some((side(18).unsigned_abs(), side(22).unsigned_abs())));
    }
    Some(None)
}

/// An AWS secret access key: 40 letters, digits, `/` and `+` with no prefix
/// to know it by. A key's kinds of letters alternate far more than a path's
/// or a long name's.
fn aws_secret(w: &str) -> bool {
    if w.len() != 40 {
        return false;
    }
    let kind = |b: u8| match b {
        b'a'..=b'z' => 1,
        b'A'..=b'Z' => 2,
        b'0'..=b'9' => 3,
        b'/' | b'+' => 4,
        _ => 0,
    };
    let kinds: Vec<u8> = w.bytes().map(kind).collect();
    !kinds.contains(&0)
        && (1..=3).all(|k| kinds.contains(&k))
        && kinds.windows(2).filter(|p| p[0] != p[1]).count() >= 16
}

/// Whether copied text looks like a secret: a known token anywhere in it, a
/// private key, or one long unbroken run of mixed letters and digits.
pub fn looks_secret(text: &str) -> bool {
    let t = text.trim();
    if t.contains("PRIVATE KEY-----") {
        return true;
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
    let known = |w: &str| PREFIXES.iter().any(|p| w.starts_with(p));
    // `export TOKEN=ghp_...`, `Authorization: Bearer eyJ...`. The digit keeps
    // out words such as "sk-something-long-enough".
    let split = |c: char| c.is_whitespace() || "\"'`=:,;()<>".contains(c);
    if t.split(split)
        .any(|w| w.len() >= 20 && known(w) && w.bytes().any(|b| b.is_ascii_digit()))
    {
        return true;
    }
    if t.split(split).any(aws_secret) {
        return true;
    }
    if t.len() < 20 || t.len() > 400 || t.contains(char::is_whitespace) {
        return false;
    }
    if known(t) {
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

    fn copy(s: &Store, data: &[u8], at: f64) -> Option<Entry> {
        s.add(Copied { data, from: "", at }, 10, 10).unwrap()
    }

    const TOKEN: &str = "ghp_a1B2c3D4e5F6g7H8i9J0kLmNoPqRsTuV";

    #[test]
    fn a_pinned_secret_stays_until_unpinned() {
        let (s, d) = store();
        let e = copy(&s, TOKEN.as_bytes(), 0.0).unwrap();
        s.set_pinned(&e.hash, Some(true), 1.0).unwrap();
        assert_eq!(s.list(9e9).len(), 1);
        // Copied again, it is still pinned and still a secret.
        copy(&s, TOKEN.as_bytes(), 5000.0);
        let l = s.list(9e9);
        assert!(l[0].pinned && l[0].is_secret());
        assert_eq!(s.summary(9e9), (1, None));
        s.set_pinned(&e.hash, Some(false), 6000.0).unwrap();
        assert_eq!(s.list(6599.0).len(), 1);
        assert_eq!(s.list(6601.0).len(), 0);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_token_inside_other_text_is_a_secret() {
        for t in [
            format!("export GITHUB_TOKEN={TOKEN}"),
            format!("Authorization: Bearer {TOKEN}"),
            format!("{{\"token\": \"{TOKEN}\"}}"),
            format!("{}\n{TOKEN}\n", "a line of notes\n".repeat(100)),
        ] {
            assert!(holds_secret(t.as_bytes()), "{t}");
        }
        for t in ["ship sk-something-long-enough today", "git commit -m 'eyJ'"] {
            assert!(!holds_secret(t.as_bytes()), "{t}");
        }
        assert!(!mask(TOKEN).contains("a1B2c3"));
    }

    #[test]
    fn a_broken_index_is_made_again_from_the_blobs() {
        let (s, d) = store();
        copy(&s, b"kept", 0.0);
        std::fs::write(d.join("index.json"), b"[{\"hash\":").unwrap();
        let (n, _) = s.expire_and_sweep(1.0).unwrap();
        assert_eq!(n, 1);
        assert_eq!(s.list(1.0)[0].preview, "kept");
        // And copying works again.
        copy(&s, b"next", 2.0);
        assert_eq!(s.list(3.0).len(), 2);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_byte_limit_drops_the_oldest_but_never_the_newest() {
        let (mut s, d) = store();
        s.max_bytes = 10;
        copy(&s, b"first", 0.0);
        copy(&s, b"other", 1.0);
        assert_eq!(s.list(2.0).len(), 2);
        copy(&s, b"larger than the limit", 2.0);
        let l = s.list(3.0);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].preview, "larger than the limit");
        let _ = std::fs::remove_dir_all(d);
    }

    #[cfg(unix)]
    #[test]
    fn nobody_else_can_read_the_store() {
        use std::os::unix::fs::PermissionsExt;
        let (s, d) = store();
        let e = copy(&s, b"mine", 0.0).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&d), 0o700);
        assert_eq!(mode(&d.join("blobs")), 0o700);
        assert_eq!(mode(&s.blob(&e)), 0o600);
        assert_eq!(mode(&d.join("index.json")), 0o600);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn pictures_are_known_by_their_bytes() {
        let mut bmp = b"BM\x9a\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0".to_vec();
        bmp.extend(3i32.to_le_bytes());
        bmp.extend((-2i32).to_le_bytes());
        assert_eq!(mime_of(&bmp), Some("image/bmp"));
        assert_eq!(image_kind(&bmp), Some(Some((3, 2))));
        assert_eq!(image_kind(b"BMW is a car maker from Munich"), None);
        let (s, d) = store();
        assert!(copy(&s, b"PK\x03\x04\0\0\x08", 0.0).is_none());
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
            secret: false,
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
    fn sweep_removes_tmp_and_keeps_blobs_when_the_index_is_corrupt() {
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
        let _ = std::fs::remove_dir_all(d);
    }

    fn stored(s: &Store, text: &str, from: &str, at: f64) -> Entry {
        let data = text.as_bytes();
        s.add(Copied { data, from, at }, 50, 10).unwrap().unwrap()
    }

    fn previews(s: &Store) -> Vec<String> {
        s.list(0.0).into_iter().map(|e| e.preview).collect()
    }

    /// A big screenshot can arrive after the path copied right behind it.
    #[test]
    fn a_slow_copy_goes_under_the_ones_made_after_it() {
        let (s, d) = store();
        stored(&s, "second", "", 101.0);
        stored(&s, "first, slowly", "", 100.0);
        assert_eq!(previews(&s), ["second", "first, slowly"]);
        // The clock went back an hour: what is copied next is still on top.
        stored(&s, "after", "", 101.0 - 3600.0);
        assert_eq!(previews(&s)[0], "after");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn pasting_from_history_keeps_where_it_came_from() {
        let (s, d) = store();
        stored(&s, "hello", "Slack", 1.0);
        assert_eq!(stored(&s, "hello", "", 2.0).from, "Slack");
        assert_eq!(stored(&s, "hello", "kitty", 3.0).from, "kitty");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_blob_cut_short_is_written_again() {
        let (s, d) = store();
        let e = stored(&s, "hello", "", 1.0);
        std::fs::write(s.blob(&e), b"").unwrap();
        stored(&s, "hello", "", 2.0);
        assert_eq!(s.text(&e).as_deref(), Some("hello"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn aws_secret_keys_are_secrets() {
        // The example from AWS's own documentation.
        let key = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
        assert!(looks_secret(key));
        assert!(looks_secret(&format!("export AWS_SECRET_ACCESS_KEY={key}")));
        for plain in [
            "8d8582183c973b402cbcf68c58f0d370d424eb2b",
            "crates/concourse2/src/Clipboard/HistoryS",
            "handleNotificationSettingsChanged2Times4",
        ] {
            assert_eq!(plain.len(), 40, "{plain}");
            assert!(!aws_secret(plain), "{plain}");
        }
    }
}
