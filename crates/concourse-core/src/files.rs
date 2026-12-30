//! The file index: one line per file or folder, `mtime<TAB>path`, written by
//! the daemon's native file indexer and read by the box when file search opens.

use crate::config::Files;
use crate::matcher::Ranker;
use nucleo_matcher::Utf32Str;
use std::borrow::Cow;
use std::collections::BinaryHeap;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Filesystems on a disk of this machine.
const LOCAL: &[&str] = &[
    "ext2", "ext3", "ext4", "btrfs", "xfs", "f2fs", "zfs", "bcachefs",
];

/// What is mounted strictly under `root`: the local disks the index reads
/// too, and the mounts it leaves out (network shares, removable drives).
/// Hidden and excluded ones are in neither.
pub fn mounts_under(root: &Path, cfg: &Files) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let info = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    split_mounts(&info, root, &cfg.exclude)
}

fn split_mounts(info: &str, root: &Path, exclude: &[String]) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut local, mut left): (Vec<PathBuf>, Vec<PathBuf>) = (vec![], vec![]);
    for line in info.lines() {
        // "36 35 98:0 /mnt1 /mnt/parent rw shared:1 - ext4 /dev/sda1 rw"
        let Some((head, tail)) = line.split_once(" - ") else {
            continue;
        };
        let (Some(at), Some(kind)) = (
            head.split_whitespace().nth(4),
            tail.split_whitespace().next(),
        ) else {
            continue;
        };
        // autofs is the mount point before anything is mounted.
        if kind == "autofs" {
            continue;
        }
        let at = PathBuf::from(unescape(at));
        let Some(rel) = at.strip_prefix(root).ok().filter(|r| *r != Path::new("")) else {
            continue;
        };
        let words = rel.to_string_lossy();
        let slashed = format!("/{words}/");
        if words.split('/').any(|p| p.starts_with('.'))
            || exclude
                .iter()
                .any(|x| slashed.contains(&format!("/{}/", x.trim_matches('/'))))
        {
            continue;
        }
        let list = if LOCAL.contains(&kind) {
            &mut local
        } else {
            &mut left
        };
        if !list.contains(&at) {
            list.push(at);
        }
    }
    (local, left)
}

/// mountinfo writes a space as `\040`.
fn unescape(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

/// One indexed path stored as offsets into [`FileIndex`]'s backing buffer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileEntry {
    pub start: u32,
    pub end: u32,
    pub mtime: f64,
    pub depth: u16,
    pub dir: bool,
    pub ascii: bool,
}

/// Compact file index: one backing `String` holding every path, plus fixed-size
/// entries referencing slices inside it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileIndex {
    data: String,
    entries: Vec<FileEntry>,
}

impl FileIndex {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn push(&mut self, path: &str, mtime: f64, dir: bool) {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() || self.data.len().saturating_add(trimmed.len()) > u32::MAX as usize {
            return;
        }
        let start = self.data.len() as u32;
        self.data.push_str(trimmed);
        let end = self.data.len() as u32;
        let path_bytes = trimmed.as_bytes();
        let depth = count_slashes(path_bytes);
        let ascii = path_bytes.is_ascii();
        self.entries.push(FileEntry {
            start,
            end,
            mtime: if mtime.is_finite() { mtime } else { 0.0 },
            depth,
            dir,
            ascii,
        });
    }

    pub fn path(&self, i: usize) -> &str {
        let e = &self.entries[i];
        &self.data[e.start as usize..e.end as usize]
    }

    pub fn mtime(&self, i: usize) -> f64 {
        self.entries[i].mtime
    }

    pub fn is_dir(&self, i: usize) -> bool {
        self.entries[i].dir
    }

    pub fn depth(&self, i: usize) -> u16 {
        self.entries[i].depth
    }

    pub fn entry(&self, i: usize) -> Option<&FileEntry> {
        self.entries.get(i)
    }

    pub fn path_of(&self, e: &FileEntry) -> &str {
        &self.data[e.start as usize..e.end as usize]
    }
}

const IO_BUF: usize = 64 * 1024;

#[cfg(unix)]
#[inline]
pub(crate) fn memchr_byte(needle: u8, hay: &[u8]) -> Option<usize> {
    if hay.is_empty() {
        return None;
    }
    // SAFETY: `hay` is valid for `hay.len()` bytes; `libc::memchr` returns null
    // or a pointer within `hay`.
    let p = unsafe { libc::memchr(hay.as_ptr().cast(), needle as libc::c_int, hay.len()) };
    if p.is_null() {
        None
    } else {
        Some(p as usize - hay.as_ptr() as usize)
    }
}

#[cfg(not(unix))]
#[inline]
pub(crate) fn memchr_byte(needle: u8, hay: &[u8]) -> Option<usize> {
    hay.iter().position(|&b| b == needle)
}

fn count_slashes(bytes: &[u8]) -> u16 {
    const MASK: u64 = 0x2f2f_2f2f_2f2f_2f2f;
    const NO_MSB: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    const HI: u64 = 0x8080_8080_8080_8080;
    let mut slashes = 0usize;
    let (chunks, rem) = bytes.as_chunks::<8>();
    for c in chunks {
        let w = u64::from_ne_bytes(*c) ^ MASK;
        let nz = (((w & NO_MSB) + NO_MSB) | w) & HI;
        slashes += (!nz & HI).count_ones() as usize;
    }
    for &b in rem {
        slashes += usize::from(b == b'/');
    }
    slashes.min(u16::MAX as usize) as u16
}

fn parse_mtime_bytes(bytes: &[u8]) -> f64 {
    if bytes.is_empty() {
        return 0.0;
    }
    if bytes.len() <= 19 {
        let mut val = 0u64;
        let mut fast = true;
        for &b in bytes {
            let d = b.wrapping_sub(b'0');
            if d <= 9 {
                val = val * 10 + d as u64;
            } else {
                fast = false;
                break;
            }
        }
        if fast {
            return val as f64;
        }
    }
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|m| m.is_finite())
        .unwrap_or(0.0)
}

/// Writes the index for `paths` (as fd printed them; folders end in `/`),
/// skipping the atomic rewrite when the generated bytes match the existing
/// file. Returns `(entry_count, changed)`.
pub fn write_index_if_changed(
    out: &Path,
    mut paths: impl Iterator<Item = String>,
) -> std::io::Result<(usize, bool)> {
    write_index_if_changed_stream(out, |buf| {
        buf.clear();
        match paths.next() {
            Some(p) => {
                buf.push_str(&p);
                Ok(true)
            }
            None => Ok(false),
        }
    })
}

/// Streaming variant of [`write_index_if_changed`] that reuses a single caller
/// buffer per path instead of allocating a `String` per entry.
pub fn write_index_if_changed_stream<F>(
    out: &Path,
    mut next_line: F,
) -> std::io::Result<(usize, bool)>
where
    F: FnMut(&mut String) -> std::io::Result<bool>,
{
    write_index_entries_if_changed(out, |buf| {
        if !next_line(buf)? {
            return Ok(None);
        }
        let p = buf.trim_end_matches(['\n', '\r']);
        let t = std::fs::symlink_metadata(p.trim_end_matches('/'))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        Ok(Some(t))
    })
}

/// Streaming index writer taking `(path, mtime_secs)` directly so callers that
/// already have directory-walk metadata avoid re-statting every path.
/// Skips the atomic rewrite when generated bytes match the existing file.
/// Returns `(entry_count, changed)`.
pub fn write_index_entries_if_changed<F>(
    out: &Path,
    mut next_entry: F,
) -> std::io::Result<(usize, bool)>
where
    F: FnMut(&mut String) -> std::io::Result<Option<u64>>,
{
    use std::fmt::Write as _;
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = out.with_extension("tmp");
    let mut existing = std::fs::File::open(out)
        .ok()
        .map(|f| BufReader::with_capacity(IO_BUF, f));
    let mut matched_bytes = 0u64;
    let mut cmp_buf = Vec::new();
    let mut created_tmp = false;
    let res = (|| -> std::io::Result<(usize, bool)> {
        let mut writer: Option<BufWriter<std::fs::File>> = if existing.is_none() {
            let f = std::fs::File::create(&tmp)?;
            created_tmp = true;
            Some(BufWriter::with_capacity(IO_BUF, f))
        } else {
            None
        };
        let mut path_buf = String::with_capacity(256);
        let mut line_buf = String::with_capacity(256);
        let mut n = 0usize;
        while let Some(t) = next_entry(&mut path_buf)? {
            let p = path_buf.trim_end_matches(['\n', '\r']);
            line_buf.clear();
            let _ = writeln!(line_buf, "{t}\t{p}");
            let bytes = line_buf.as_bytes();
            if let Some(w) = writer.as_mut() {
                w.write_all(bytes)?;
            } else if let Some(reader) = existing.as_mut() {
                cmp_buf.resize(bytes.len(), 0);
                let same = match read_exact_or_eof(reader, &mut cmp_buf)? {
                    Some(got) => got == bytes.len() && cmp_buf[..got] == *bytes,
                    None => false,
                };
                if same {
                    matched_bytes += bytes.len() as u64;
                } else {
                    let mut prev = reader.get_ref().try_clone()?;
                    prev.seek(SeekFrom::Start(0))?;
                    let f = std::fs::File::create(&tmp)?;
                    created_tmp = true;
                    let mut w = BufWriter::with_capacity(IO_BUF, f);
                    if matched_bytes > 0 {
                        std::io::copy(&mut prev.take(matched_bytes), &mut w)?;
                    }
                    w.write_all(bytes)?;
                    existing = None;
                    writer = Some(w);
                }
            }
            n += 1;
        }
        if let Some(mut w) = writer {
            w.flush()?;
            drop(w);
            std::fs::rename(&tmp, out)?;
            return Ok((n, true));
        }
        if let Some(reader) = existing.as_mut() {
            let mut extra = [0u8; 1];
            let has_extra = loop {
                match reader.read(&mut extra) {
                    Ok(k) => break k != 0,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            };
            if has_extra {
                let mut prev = reader.get_ref().try_clone()?;
                prev.seek(SeekFrom::Start(0))?;
                let f = std::fs::File::create(&tmp)?;
                created_tmp = true;
                let mut w = BufWriter::with_capacity(IO_BUF, f);
                if matched_bytes > 0 {
                    std::io::copy(&mut prev.take(matched_bytes), &mut w)?;
                }
                w.flush()?;
                drop(w);
                std::fs::rename(&tmp, out)?;
                return Ok((n, true));
            }
        }
        Ok((n, false))
    })();
    if res.is_err() && created_tmp {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

fn read_exact_or_eof(r: &mut impl Read, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => return Ok((filled > 0).then_some(filled)),
            Ok(k) => filled += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(Some(filled))
}

/// Writes the index for `paths` (as fd printed them; folders end in `/`).
/// Each one is stat'ed for its time.
pub fn write_index(out: &Path, paths: impl Iterator<Item = String>) -> std::io::Result<usize> {
    write_index_if_changed(out, paths).map(|(n, _)| n)
}

fn parse_index_chunk(bytes: &[u8], base_off: usize, all_ascii: bool) -> Vec<FileEntry> {
    let mut entries = Vec::with_capacity(bytes.len() / 56);
    let mut pos = 0usize;
    while pos < bytes.len() {
        let line_start = pos;
        let line_end_raw = match memchr_byte(b'\n', &bytes[pos..]) {
            Some(rel) => {
                pos += rel + 1;
                line_start + rel
            }
            None => {
                pos = bytes.len();
                bytes.len()
            }
        };
        let line_end = if line_end_raw > line_start && bytes[line_end_raw - 1] == b'\r' {
            line_end_raw - 1
        } else {
            line_end_raw
        };
        let line = &bytes[line_start..line_end];
        let scan_limit = line.len().min(20);
        let mut val = 0u64;
        let mut k = 0usize;
        let mut fast = true;
        let mut found_tab = None;
        while k < scan_limit {
            let b = line[k];
            if b == b'\t' {
                found_tab = Some(k);
                break;
            }
            let d = b.wrapping_sub(b'0');
            if fast && k < 19 && d <= 9 {
                val = val * 10 + d as u64;
            } else {
                fast = false;
            }
            k += 1;
        }
        let (tab_rel, mtime) = match found_tab {
            Some(rel) if rel > 0 && fast => (rel, val as f64),
            Some(rel) => (rel, parse_mtime_bytes(&line[..rel])),
            None => {
                let Some(tail_rel) = memchr_byte(b'\t', &line[scan_limit..]) else {
                    continue;
                };
                let rel = scan_limit + tail_rel;
                (rel, parse_mtime_bytes(&line[..rel]))
            }
        };
        let p_start = line_start + tab_rel + 1;
        let mut p_end = line_end;
        let dir = p_end > p_start && bytes[p_end - 1] == b'/';
        while p_end > p_start && bytes[p_end - 1] == b'/' {
            p_end -= 1;
        }
        if p_end == p_start {
            continue;
        }
        let path_bytes = &bytes[p_start..p_end];
        let depth = count_slashes(path_bytes);
        let ascii = all_ascii || path_bytes.is_ascii();
        entries.push(FileEntry {
            start: (base_off + p_start) as u32,
            end: (base_off + p_end) as u32,
            mtime,
            depth,
            dir,
            ascii,
        });
    }
    entries
}

pub fn read_index(path: &Path) -> FileIndex {
    let Ok(bytes) = std::fs::read(path) else {
        return FileIndex::default();
    };
    if bytes.len() > u32::MAX as usize {
        return FileIndex::default();
    }
    if bytes.len() >= 256 * 1024 {
        let mut ranges = Vec::with_capacity(6);
        let mut lo = 0usize;
        let target_step = bytes.len() / 6;
        while lo < bytes.len() {
            let next_target = lo.saturating_add(target_step);
            let hi = if ranges.len() == 5 || next_target >= bytes.len() {
                bytes.len()
            } else {
                match memchr_byte(b'\n', &bytes[next_target..]) {
                    Some(rel) => next_target + rel + 1,
                    None => bytes.len(),
                }
            };
            ranges.push((lo, hi));
            lo = hi;
        }
        let parts: Vec<Option<Vec<FileEntry>>> = crate::pool::map_chunks(ranges.len(), 5, |ci| {
            let (lo, hi) = ranges[ci];
            let slice = &bytes[lo..hi];
            let ascii = slice.is_ascii();
            if !ascii && std::str::from_utf8(slice).is_err() {
                return None;
            }
            Some(parse_index_chunk(slice, lo, ascii))
        });
        let mut total = 0usize;
        for part in &parts {
            match part {
                Some(v) => total += v.len(),
                None => return FileIndex::default(),
            }
        }
        let mut entries = Vec::with_capacity(total);
        for part in parts {
            entries.extend(part.unwrap());
        }
        // SAFETY: Disjoint contiguous ranges covering `0..bytes.len()` were
        // split only on ASCII `b'\n'` and each range was validated as UTF-8.
        let data = unsafe { String::from_utf8_unchecked(bytes) };
        return FileIndex { data, entries };
    }
    let all_ascii = bytes.is_ascii();
    let data = if all_ascii {
        // SAFETY: bytes.is_ascii() verified every byte is < 0x80, which is valid UTF-8.
        unsafe { String::from_utf8_unchecked(bytes) }
    } else {
        let Ok(s) = String::from_utf8(bytes) else {
            return FileIndex::default();
        };
        s
    };
    let entries = parse_index_chunk(data.as_bytes(), 0, all_ascii);
    FileIndex { data, entries }
}

/// The index's age in seconds, if there is one.
pub fn age(path: &Path, now: f64) -> Option<f64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    let t = t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
    Some((now - t).max(0.0))
}

#[derive(Clone, Copy)]
struct TopHit {
    score: f64,
    idx: usize,
}

impl PartialEq for TopHit {
    fn eq(&self, other: &Self) -> bool {
        self.score.total_cmp(&other.score).is_eq() && self.idx == other.idx
    }
}

impl Eq for TopHit {}

impl PartialOrd for TopHit {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

// Reversed so BinaryHeap pops the worst hit (lowest score; on tie, largest index).
impl Ord for TopHit {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.idx.cmp(&other.idx))
    }
}

fn common_prefix<'a>(items: &[&'a str]) -> &'a str {
    let Some((&first, rest)) = items.split_first() else {
        return "";
    };
    let mut end = first.len();
    for s in rest {
        end = first
            .bytes()
            .zip(s.bytes())
            .take(end)
            .take_while(|(a, b)| a == b)
            .count();
        if end == 0 {
            break;
        }
    }
    while !first.is_char_boundary(end) {
        end -= 1;
    }
    &first[..end]
}

const INV_WEEK: f64 = 1.0 / 604_800.0;
const PAR_FILES_MIN: usize = 2_000;

#[allow(clippy::too_many_arguments)]
fn search_chunk(
    index: &FileIndex,
    base_idx: usize,
    entries: &[FileEntry],
    mut ranker: Option<&mut Ranker>,
    now: f64,
    work_prefix: &str,
    work_refs: &[&str],
    limit: usize,
    cancel: &(impl Fn() -> bool + Sync),
) -> Option<Vec<TopHit>> {
    let has_work = !work_refs.is_empty();
    let mut heap: BinaryHeap<TopHit> = BinaryHeap::with_capacity(limit.min(entries.len()));
    let mut worst_score = f64::NEG_INFINITY;
    let mut full = false;
    let mut scratch = Vec::new();
    for (local_i, e) in entries.iter().enumerate() {
        let i = base_idx + local_i;
        if (local_i & 0xfff) == 0 && cancel() {
            return None;
        }
        let path = index.path_of(e);
        let m = match ranker.as_mut() {
            None => 0.0,
            Some(r) => {
                let hay = if e.ascii {
                    Utf32Str::Ascii(path.as_bytes())
                } else {
                    Utf32Str::new(path, &mut scratch)
                };
                match r.score_utf32(hay) {
                    Some(s) => s as f64,
                    None => continue,
                }
            }
        };
        let depth_pen = e.depth as f64;
        if full && m + 45.0 - depth_pen <= worst_score {
            continue;
        }
        let fresh = 30.0 / (1.0 + (now - e.mtime).max(0.0) * INV_WEEK);
        if full && m + fresh + 15.0 - depth_pen <= worst_score {
            continue;
        }
        let at_work = if has_work
            && (work_prefix.is_empty() || path.starts_with(work_prefix))
            && work_refs.iter().any(|w| {
                // `LaunchPad` is not where `LaunchPad-old` is.
                path.strip_prefix(w)
                    .is_some_and(|r| r.is_empty() || r.starts_with('/') || w.ends_with('/'))
            }) {
            15.0
        } else {
            0.0
        };
        // Shallow paths are what people mean more often.
        let score = m + fresh + at_work - depth_pen;
        if full && score <= worst_score {
            continue;
        }
        let hit = TopHit { score, idx: i };
        if !full {
            heap.push(hit);
            if heap.len() == limit {
                full = true;
                worst_score = heap.peek().unwrap().score;
            }
        } else {
            *heap.peek_mut().unwrap() = hit;
            worst_score = heap.peek().unwrap().score;
        }
    }
    Some(heap.into_vec())
}

/// The best `limit` paths for `query`: the match first, then how recently
/// it changed, then whether it sits in a repo root you work in.
pub fn search(
    index: &FileIndex,
    query: &str,
    now: f64,
    work: &[PathBuf],
    limit: usize,
) -> Vec<usize> {
    search_with(index, None, query, now, work, limit, || false).unwrap_or_default()
}

/// Like [`search`], reusing a caller-owned path [`Ranker`] and checking
/// `cancel` every 4,096 entries. Returns `None` if cancelled.
pub fn search_with(
    index: &FileIndex,
    ranker: Option<&mut Ranker>,
    query: &str,
    now: f64,
    work: &[PathBuf],
    limit: usize,
    cancel: impl Fn() -> bool + Sync,
) -> Option<Vec<usize>> {
    if limit == 0 || index.is_empty() {
        return Some(vec![]);
    }
    let empty = query.trim().is_empty();
    let work_strs: Vec<Cow<'_, str>> = work.iter().map(|p| p.to_string_lossy()).collect();
    let work_refs: Vec<&str> = work_strs.iter().map(Cow::as_ref).collect();
    let work_prefix = common_prefix(&work_refs);
    let mut top = if !empty && index.entries.len() >= PAR_FILES_MIN {
        use std::sync::atomic::{AtomicBool, Ordering};
        let cancelled = AtomicBool::new(false);
        let chunk_size = (index.entries.len() / 24).clamp(256, 2048);
        let num_chunks = index.entries.len().div_ceil(chunk_size);
        let partials: Vec<Option<Vec<TopHit>>> = crate::pool::map_chunks(num_chunks, 5, |ci| {
            let base = ci * chunk_size;
            let end = (base + chunk_size).min(index.entries.len());
            crate::matcher::with_path_ranker(query, |r| {
                search_chunk(
                    index,
                    base,
                    &index.entries[base..end],
                    Some(r),
                    now,
                    work_prefix,
                    &work_refs,
                    limit,
                    &|| {
                        cancelled.load(Ordering::Relaxed)
                            || (cancel() && {
                                cancelled.store(true, Ordering::Relaxed);
                                true
                            })
                    },
                )
            })
        });
        let mut merged = Vec::with_capacity(partials.len() * limit);
        for p in partials {
            merged.extend(p?);
        }
        merged
    } else if !empty && ranker.is_none() {
        crate::matcher::with_path_ranker(query, |r| {
            search_chunk(
                index,
                0,
                &index.entries,
                Some(r),
                now,
                work_prefix,
                &work_refs,
                limit,
                &cancel,
            )
        })?
    } else {
        search_chunk(
            index,
            0,
            &index.entries,
            if empty { None } else { ranker },
            now,
            work_prefix,
            &work_refs,
            limit,
            &cancel,
        )?
    };
    if top.len() > limit {
        top.select_nth_unstable(limit);
        top.truncate(limit);
    }
    top.sort_unstable();
    Some(top.into_iter().map(|h| h.idx).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second disk under home is searched; a network share is not walked.
    #[test]
    fn only_local_mounts_are_read() {
        let info = "\
22 1 0:20 / / rw shared:1 - btrfs /dev/nvme0n1p2 rw
40 22 0:21 /@home /home/me rw shared:2 - btrfs /dev/nvme0n1p2 rw
41 40 0:22 /@sites /home/me/My\\040Sites rw shared:3 - btrfs /dev/nvme1n1 rw
42 40 0:23 / /home/me/Nas rw shared:4 - autofs systemd-1 rw
43 42 0:24 / /home/me/Nas rw shared:5 - cifs //nas/x rw
44 40 0:25 / /home/me/.cache/doc rw - fuse.portal portal rw
45 40 0:26 / /home/me/work/target rw - ext4 /dev/sdb1 rw
";
        let (local, left) = split_mounts(info, Path::new("/home/me"), &["target".into()]);
        assert_eq!(local, [PathBuf::from("/home/me/My Sites")]);
        assert_eq!(left, [PathBuf::from("/home/me/Nas")]);
    }

    #[test]
    fn writes_reads_and_skips_unchanged() {
        let d = std::env::temp_dir().join(format!(
            "cc-files-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("sub/a.txt"), "x").unwrap();
        let idx = d.join("idx");
        let paths = vec![
            format!("{}/sub/", d.display()),
            format!("{}/sub/a.txt", d.display()),
        ];
        assert_eq!(
            write_index_if_changed(&idx, paths.clone().into_iter()).unwrap(),
            (2, true)
        );
        // Second identical write reports unchanged and leaves the file alone.
        assert_eq!(
            write_index_if_changed(&idx, paths.clone().into_iter()).unwrap(),
            (2, false)
        );
        let r = read_index(&idx);
        assert_eq!(r.len(), 2);
        assert!(r.is_dir(0) && !r.is_dir(1));
        assert!(r.mtime(1) > 0.0);
        assert!(r.path(1).ends_with("sub/a.txt"));
        assert_eq!(
            r.depth(1) as usize,
            r.path(1).bytes().filter(|&b| b == b'/').count()
        );
        // Truncating input rewrites the file.
        assert_eq!(
            write_index_if_changed(&idx, paths.into_iter().take(1)).unwrap(),
            (1, true)
        );
        assert_eq!(read_index(&idx).len(), 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn entries_writer_uses_given_mtimes_and_detects_changes() {
        let d = std::env::temp_dir().join(format!(
            "cc-files-entries-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        let idx = d.join("idx");
        let run = |items: &[(&str, u64)]| {
            let mut it = items.iter().copied();
            write_index_entries_if_changed(&idx, |buf| match it.next() {
                Some((p, t)) => {
                    buf.clear();
                    buf.push_str(p);
                    Ok(Some(t))
                }
                None => Ok(None),
            })
            .unwrap()
        };
        assert_eq!(run(&[("/a/", 10), ("/a/b", 20)]), (2, true));
        assert_eq!(run(&[("/a/", 10), ("/a/b", 20)]), (2, false));
        let r = read_index(&idx);
        assert_eq!(r.len(), 2);
        assert_eq!(r.mtime(0), 10.0);
        assert_eq!(r.mtime(1), 20.0);
        assert!(r.is_dir(0) && !r.is_dir(1));
        assert_eq!(run(&[("/a/", 10), ("/a/b", 21)]), (2, true));
        assert_eq!(read_index(&idx).mtime(1), 21.0);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn recent_and_at_work_rank_first() {
        let mut idx = FileIndex::default();
        idx.push("/h/old/funnel.md", 0.0, false);
        idx.push("/h/Sites/k/docs/funnel.md", 1000.0 * 86400.0, false);
        let order = search(&idx, "funnel", 1000.0 * 86400.0, &["/h/Sites".into()], 10);
        assert_eq!(order[0], 1);
    }

    #[test]
    fn bounded_search_matches_full_sort_and_offsets() {
        let mut idx = FileIndex::default();
        let now = 200.0 * 86400.0;
        let expected_paths = [
            "/a/b/c/alpha.rs",
            "/a/alpha.rs",
            "/a/b/alpha.rs",
            "/work/deep/alpha.rs",
            "/work/alpha.rs",
            "/x/other.txt",
            "/a/b/alpha_copy.rs",
            "/a/alpha_tie.rs",
            "/a/alpha_tie2.rs",
        ];
        for (i, p) in expected_paths.iter().enumerate() {
            let mtime = if i >= 7 {
                now
            } else {
                now - (i as f64) * 86400.0
            };
            idx.push(p, mtime, false);
        }
        for (i, p) in expected_paths.iter().enumerate() {
            assert_eq!(idx.path(i), *p);
            assert_eq!(idx.depth(i) as usize, p.matches('/').count());
        }
        let work = vec![PathBuf::from("/work")];
        for q in ["", "alpha"] {
            let mut ranker = (!q.is_empty()).then(|| Ranker::paths(q));
            let mut full: Vec<(usize, f64)> = (0..idx.len())
                .filter_map(|i| {
                    let p = idx.path(i);
                    let m = match ranker.as_mut() {
                        Some(r) => r.score(p)? as f64,
                        None => 0.0,
                    };
                    let days = ((now - idx.mtime(i)) / 86400.0).max(0.0);
                    let fresh = 30.0 / (1.0 + days / 7.0);
                    let at_work = if work.iter().any(|w| p.starts_with(w.to_str().unwrap())) {
                        15.0
                    } else {
                        0.0
                    };
                    Some((i, m + fresh + at_work - idx.depth(i) as f64))
                })
                .collect();
            full.sort_by(|a, b| b.1.total_cmp(&a.1));
            let full_ids: Vec<usize> = full.into_iter().take(4).map(|(i, _)| i).collect();
            assert_eq!(search(&idx, q, now, &work, 4), full_ids, "query={q:?}");
        }
        // Cancellation returns None when checked past entry 4,096.
        let mut big = FileIndex::default();
        for i in 0..5000 {
            big.push(&format!("/work/file_{i}.rs"), now - i as f64, false);
        }
        assert!(search_with(&big, None, "", now, &work, 10, || true).is_none());
    }

    #[test]
    fn count_slashes_swar_and_read_index_edge_cases() {
        for b in 0u8..=255 {
            let p1 = [b'/', b, b'/', b, b'/', b, b'/', b];
            let p2 = [b, b'/', b, b'/', b, b'/', b, b'/'];
            assert_eq!(count_slashes(&p1), 4 + u16::from(b == b'/') * 4);
            assert_eq!(count_slashes(&p2), 4 + u16::from(b == b'/') * 4);
        }
        let p_mix = [b'.', b'/', b'0', b'/', 0xff, b'/', b'a', b'/', b'/'];
        assert_eq!(count_slashes(&p_mix), 5);

        let d = std::env::temp_dir().join(format!(
            "cc-files-edge-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        let bad_utf8 = d.join("bad.idx");
        std::fs::write(&bad_utf8, b"123\t/a/\xff/b\n").unwrap();
        assert!(read_index(&bad_utf8).is_empty());

        let mixed = d.join("mixed.idx");
        std::fs::write(
            &mixed,
            "100\t/ascii/one.rs\n\
             \t/empty/mtime.rs\n\
             12.5\t/float/mtime.rs\n\
             12345678901234567890\t/twenty/digits.rs\n\
             42\t/utf8/café/two.md/\n",
        )
        .unwrap();
        let idx = read_index(&mixed);
        assert_eq!(idx.len(), 5);
        assert_eq!(idx.mtime(0), 100.0);
        assert_eq!(idx.mtime(1), 0.0);
        assert_eq!(idx.mtime(2), 12.5);
        assert_eq!(idx.mtime(3), 12345678901234567890.0_f64);
        assert_eq!(idx.mtime(4), 42.0);
        assert!(idx.is_dir(4));
        assert!(!idx.entry(4).unwrap().ascii);
        assert_eq!(idx.path(4), "/utf8/café/two.md");

        let ascii = d.join("ascii.idx");
        std::fs::write(&ascii, "7\t/a/b/c.rs\n1234567890123456789\t/d/e.rs\n").unwrap();
        let idx_a = read_index(&ascii);
        assert_eq!(idx_a.len(), 2);
        assert!(idx_a.entry(0).unwrap().ascii);
        assert_eq!(idx_a.mtime(1), 1234567890123456789u64 as f64);

        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn common_prefix_utf8_and_parallel_equivalence() {
        assert_eq!(common_prefix(&["/x/é", "/x/è"]), "/x/");
        assert_eq!(common_prefix(&["/x/中a", "/x/文b"]), "/x/");

        let now = 200.0 * 86400.0;
        let work = vec![PathBuf::from("/work/é"), PathBuf::from("/work/è")];
        let work_strs: Vec<Cow<'_, str>> = work.iter().map(|p| p.to_string_lossy()).collect();
        let work_refs: Vec<&str> = work_strs.iter().map(Cow::as_ref).collect();
        let wp = common_prefix(&work_refs);

        for count in [2_500usize, 9_000usize] {
            let mut idx = FileIndex::default();
            for i in 0..count {
                let dir = match i % 5 {
                    0 => "/work/é/src",
                    1 => "/work/è/crates",
                    2 => "/other/docs",
                    3 => "/home/nate/Sites/concourse",
                    _ => "/var/cache/pkg",
                };
                idx.push(
                    &format!("{dir}/item_{i}_main.rs"),
                    now - (i as f64) * 37.0,
                    false,
                );
            }
            let par = search(&idx, "main", now, &work, 25);
            let via_none = search_with(&idx, None, "main", now, &work, 25, || false).unwrap();
            assert_eq!(par, via_none, "count={count}");

            let mut r = Ranker::paths("main");
            let mut serial = search_chunk(
                &idx,
                0,
                &idx.entries,
                Some(&mut r),
                now,
                wp,
                &work_refs,
                25,
                &|| false,
            )
            .unwrap();
            serial.sort_unstable();
            let serial_ids: Vec<usize> = serial.into_iter().map(|h| h.idx).collect();
            assert_eq!(par, serial_ids, "count={count}");
        }
    }

    #[test]
    fn read_index_parallel_matches_serial_and_rejects_bad_utf8() {
        let d = std::env::temp_dir().join(format!(
            "cc-files-par-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        let mut ascii_buf = String::with_capacity(340 * 1024);
        let mut utf8_buf = String::with_capacity(340 * 1024);
        for i in 0..6000 {
            let line_a = format!(
                "{}\t/home/nate/Sites/project-{}/crates/core/src/file_{i}.rs\n",
                1_700_000_000 + i,
                i % 10
            );
            ascii_buf.push_str(&line_a);
            let line_u = if i % 13 == 0 {
                format!(
                    "{}\t/home/nate/Sites/café-{}/docs/note_{i}.md/\n",
                    1_700_000_000 + i,
                    i % 7
                )
            } else {
                line_a
            };
            utf8_buf.push_str(&line_u);
        }
        assert!(ascii_buf.len() > 300 * 1024);
        assert!(utf8_buf.len() > 300 * 1024);

        let ascii_path = d.join("ascii.idx");
        std::fs::write(&ascii_path, &ascii_buf).unwrap();
        let par_a = read_index(&ascii_path);
        let ser_a = parse_index_chunk(ascii_buf.as_bytes(), 0, true);
        assert_eq!(par_a.entries, ser_a);

        let utf8_path = d.join("utf8.idx");
        std::fs::write(&utf8_path, &utf8_buf).unwrap();
        let par_u = read_index(&utf8_path);
        let ser_u = parse_index_chunk(utf8_buf.as_bytes(), 0, false);
        assert_eq!(par_u.entries, ser_u);
        assert_eq!(par_u.path(0), "/home/nate/Sites/café-0/docs/note_0.md");
        assert!(par_u.is_dir(0));
        assert!(!par_u.entry(0).unwrap().ascii);
        assert!(par_u.entry(1).unwrap().ascii);

        let mut bad_buf = utf8_buf.into_bytes();
        let mid = bad_buf.len() / 2;
        bad_buf[mid] = 0xff;
        let bad_path = d.join("bad.idx");
        std::fs::write(&bad_path, &bad_buf).unwrap();
        assert!(read_index(&bad_path).is_empty());

        let _ = std::fs::remove_dir_all(d);
    }

    /// A big index is searched in chunks, and each must still notice that
    /// the query it is for has been replaced.
    #[test]
    fn a_big_search_can_be_cancelled() {
        let mut index = FileIndex::default();
        for i in 0..PAR_FILES_MIN * 4 {
            index.push(&format!("/home/me/notes/{i}.md"), 0.0, false);
        }
        assert!(search_with(&index, None, "notes", 0.0, &[], 10, || true).is_none());
        assert!(search_with(&index, None, "notes", 0.0, &[], 10, || false).is_some());
    }
}
