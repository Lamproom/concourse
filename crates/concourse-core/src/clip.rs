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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
        std::fs::create_dir_all(self.dir.join("blobs"))?;
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join("lock"))?;
        f.lock()?;
        Ok(f)
    }

    fn read_raw(&self) -> Vec<Entry> {
        std::fs::read(self.index())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn index_mtime(&self) -> Option<std::time::SystemTime> {
        std::fs::metadata(self.index()).ok()?.modified().ok()
    }

    /// Returns `(active_count, earliest_expiry)` without rewriting disk.
    pub fn summary(&self, now: f64) -> (usize, Option<f64>) {
        let entries = self.read_raw();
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
        let tmp = self.dir.join("index.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(entries)?)?;
        std::fs::rename(tmp, self.index())
    }

    pub fn text(&self, e: &Entry) -> Option<String> {
        std::fs::read_to_string(self.blob(e)).ok()
    }

    /// Reads at most `max_bytes` from a text blob for search indexing.
    pub fn excerpt(&self, e: &Entry, max_bytes: usize) -> Option<String> {
        use std::io::Read;
        let f = File::open(self.blob(e)).ok()?;
        let mut buf = Vec::new();
        f.take(max_bytes as u64).read_to_end(&mut buf).ok()?;
        Some(String::from_utf8_lossy(&buf).into_owned())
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
                let text = String::from_utf8_lossy(data);
                let expires = looks_secret(&text).then_some(c.at + secret_minutes as f64 * 60.0);
                (Kind::Text, crate::text::one_line(&text, 300), None, expires)
            }
        };
        let hash = hash(data);
        let _lock = self.lock()?;
        let mut entries = self.list(c.at);
        let pinned = entries.iter().any(|e| e.hash == hash && e.pinned);
        entries.retain(|e| e.hash != hash);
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
            std::fs::write(&tmp, data)?;
            std::fs::rename(tmp, &blob)?;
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
                return true;
            }
            unpinned += 1;
            unpinned <= max_items
        });
    }

    /// Removes blobs no entry names.
    fn sweep(&self, entries: &[Entry]) {
        let keep: std::collections::BTreeSet<PathBuf> =
            entries.iter().map(|e| self.blob(e)).collect();
        if let Ok(rd) = std::fs::read_dir(self.dir.join("blobs")) {
            for f in rd.flatten() {
                let p = f.path();
                if !keep.contains(&p) && p.extension().is_some_and(|x| x == "txt" || x == "png") {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }

    pub fn set_pinned(&self, hash: &str, pinned: Option<bool>, now: f64) -> std::io::Result<bool> {
        let _lock = self.lock()?;
        let mut entries = self.list(now);
        let mut to = false;
        for e in entries.iter_mut().filter(|e| e.hash == hash) {
            e.pinned = pinned.unwrap_or(!e.pinned);
            to = e.pinned;
        }
        self.write(&entries)?;
        Ok(to)
    }

    pub fn forget(&self, hash: &str, now: f64) -> std::io::Result<()> {
        let _lock = self.lock()?;
        let mut entries = self.list(now);
        entries.retain(|e| e.hash != hash);
        self.write(&entries)?;
        self.sweep(&entries);
        Ok(())
    }

    /// Forgets everything but the pinned entries.
    pub fn clear(&self, now: f64) -> std::io::Result<usize> {
        let _lock = self.lock()?;
        let mut entries = self.list(now);
        let before = entries.len();
        entries.retain(|e| e.pinned);
        self.write(&entries)?;
        self.sweep(&entries);
        Ok(before - entries.len())
    }

    /// Drops expired entries and their blobs (the daemon calls it now and
    /// then, so a token's bytes leave the disk on time).
    pub fn expire(&self, now: f64) -> std::io::Result<()> {
        if !self.index().exists() {
            return Ok(());
        }
        let _lock = self.lock()?;
        let mut entries = self.read_raw();
        let before = entries.len();
        entries.retain(|e| e.expires.is_none_or(|t| t > now));
        if entries.len() == before {
            return Ok(());
        }
        self.write(&entries)?;
        self.sweep(&entries);
        Ok(())
    }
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
    if t.contains(char::is_whitespace) || t.len() < 20 || t.len() > 400 {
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
    let lower = t.chars().filter(|c| c.is_ascii_lowercase()).count();
    let upper = t.chars().filter(|c| c.is_ascii_uppercase()).count();
    let digit = t.chars().filter(|c| c.is_ascii_digit()).count();
    let other = t.chars().filter(|c| !c.is_ascii_alphanumeric()).count();
    let classes = [lower, upper, digit].iter().filter(|n| **n > 0).count();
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
}
