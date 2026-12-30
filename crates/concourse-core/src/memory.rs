//! Incremental local SQLite FTS5 index over cross-agent transcripts:
//! Claude Code JSONL (`~/.claude/projects`, `~/.claude-work/projects`),
//! Antigravity `transcript.jsonl` (`~/.t3/userdata/providers/antigravity`),
//! and T3 Code thread messages (`statev2.sqlite`, read-only and batched so
//! live T3 is never locked). Supports transparent streaming decompression of
//! cold `.jsonl.zst` files via pure-Rust `ruzstd`.

use crate::config::Memory as MemoryConfig;
use crate::paths;
use crate::time;
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

const SCHEMA_VERSION: &str = "1";
const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_CONTENT_CHARS: usize = 4096;
const T3_BATCH_SIZE: i64 = 2000;

/// Filter tab for the Concourse `Memory` view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemorySource {
    #[default]
    All,
    Claude,
    Antigravity,
    T3,
    Notes,
    Logbook,
}

impl MemorySource {
    pub const ALL: &'static [MemorySource] = &[
        MemorySource::All,
        MemorySource::Claude,
        MemorySource::Antigravity,
        MemorySource::T3,
        MemorySource::Notes,
        MemorySource::Logbook,
    ];

    pub fn label(self) -> &'static str {
        match self {
            MemorySource::All => "All",
            MemorySource::Claude => "Claude",
            MemorySource::Antigravity => "Antigravity",
            MemorySource::T3 => "T3",
            MemorySource::Notes => "Notes",
            MemorySource::Logbook => "Logbook",
        }
    }

    pub fn from_word(w: &str) -> Option<MemorySource> {
        match w.to_ascii_lowercase().as_str() {
            "all" => Some(MemorySource::All),
            "claude" | "cc" | "claude-code" | "claude-work" | "cw" => Some(MemorySource::Claude),
            "antigravity" | "ag" | "agy" => Some(MemorySource::Antigravity),
            "t3" | "t3code" | "thread" | "threads" => Some(MemorySource::T3),
            "notes" | "note" | "md" | "docs" => Some(MemorySource::Notes),
            "logbook" | "lb" | "meeting" | "meetings" => Some(MemorySource::Logbook),
            _ => None,
        }
    }

    /// Database `kind` values included by this filter (`None` means no DB filter).
    pub fn db_kinds(self) -> Option<&'static [&'static str]> {
        match self {
            MemorySource::All => None,
            MemorySource::Claude => Some(&["claude", "claude-work"]),
            MemorySource::Antigravity => Some(&["antigravity"]),
            MemorySource::T3 => Some(&["t3"]),
            MemorySource::Notes | MemorySource::Logbook => Some(&[]),
        }
    }
}

/// Parsed inline filter query for `Memory` mode.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MemoryQuery {
    pub text: String,
    pub source: Option<MemorySource>,
    pub project: Option<String>,
    pub after_ts: Option<f64>,
}

impl MemoryQuery {
    pub fn parse(raw: &str, now: f64) -> MemoryQuery {
        let mut q = MemoryQuery::default();
        let mut words = Vec::new();
        for tok in raw.split_whitespace() {
            if let Some((k, v)) = tok.split_once(':') {
                let key = k.to_ascii_lowercase();
                let val = v.trim();
                if !val.is_empty() {
                    match key.as_str() {
                        "project" | "repo" => {
                            q.project = Some(val.to_string());
                            continue;
                        }
                        "from" | "source" => {
                            if let Some(src) = MemorySource::from_word(val) {
                                q.source = Some(src);
                                continue;
                            }
                        }
                        "after" | "since" => {
                            if let Some(ts) = parse_after_filter(val, now) {
                                q.after_ts = Some(ts);
                                continue;
                            }
                        }
                        _ => {}
                    }
                }
            }
            words.push(tok);
        }
        q.text = words.join(" ");
        q
    }
}

fn parse_after_filter(val: &str, now: f64) -> Option<f64> {
    if let Some(span) = time::span(val) {
        return Some((now - span).max(0.0));
    }
    parse_iso_date_start(val)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryHit {
    pub session_id: String,
    pub kind: String,
    pub project: String,
    pub title: String,
    pub path: String,
    pub cwd: String,
    pub branch: String,
    pub seq: i64,
    pub role: String,
    pub ts: f64,
    pub line_no: usize,
    /// Snippet text with `\x01` / `\x02` highlight markers around matches.
    pub snippet: String,
    pub score: f64,
    pub msg_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextMessage {
    pub seq: i64,
    pub role: String,
    pub ts: f64,
    pub line_no: usize,
    pub content: String,
    pub is_match: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MemoryStats {
    pub sessions: usize,
    pub messages: usize,
    pub by_kind: Vec<(String, usize)>,
    pub projects: Vec<(String, usize)>,
    pub indexed_at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct IndexSummary {
    pub sessions: usize,
    pub messages: usize,
    pub files_indexed: usize,
    pub files_skipped: usize,
    pub files_pruned: usize,
    pub t3_rows_indexed: usize,
    pub indexed_at: f64,
    pub elapsed_ms: u64,
}

/// Lightweight metadata file written next to `memory.sqlite` so the resident
/// daemon can read counts without opening SQLite.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MemoryMeta {
    pub sessions: usize,
    pub messages: usize,
    pub indexed_at: Option<f64>,
    #[serde(default)]
    pub problem: Option<String>,
}

pub fn read_meta(path: &Path) -> MemoryMeta {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn write_meta(path: &Path, meta: &MemoryMeta) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_vec(meta).map_err(|e| e.to_string())?;
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn open_rw(db_path: &Path) -> Result<Connection, String> {
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create memory cache dir: {e}"))?;
    }
    let conn = Connection::open(db_path).map_err(|e| format!("open memory db: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -4000;
         PRAGMA busy_timeout = 5000;",
    )
    .map_err(|e| format!("configure memory db: {e}"))?;
    ensure_schema(&conn)?;
    Ok(conn)
}

fn open_ro(db_path: &Path) -> Result<Connection, String> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db_path, flags)
        .map_err(|e| format!("open memory db ro: {e}"))?;
    conn.execute_batch(
        "PRAGMA cache_size = -2000;
         PRAGMA query_only = ON;
         PRAGMA busy_timeout = 2000;",
    )
    .map_err(|e| format!("configure memory db ro: {e}"))?;
    Ok(conn)
}

fn ensure_schema(conn: &Connection) -> Result<(), String> {
    let cur_ver: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .ok();
    if cur_ver.as_deref() == Some(SCHEMA_VERSION) {
        return Ok(());
    }
    conn.execute_batch(
        "DROP TABLE IF EXISTS messages_fts;
         DROP TABLE IF EXISTS messages;
         DROP TABLE IF EXISTS sessions;
         DROP TABLE IF EXISTS sources;
         DROP TABLE IF EXISTS meta;

         CREATE TABLE meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );
         CREATE TABLE sources (
             path TEXT PRIMARY KEY,
             kind TEXT NOT NULL,
             mtime_ns INTEGER NOT NULL,
             size INTEGER NOT NULL,
             ino INTEGER NOT NULL,
             session_id TEXT NOT NULL
         );
         CREATE TABLE sessions (
             id TEXT PRIMARY KEY,
             kind TEXT NOT NULL,
             project TEXT NOT NULL,
             title TEXT NOT NULL,
             path TEXT NOT NULL,
             cwd TEXT NOT NULL,
             branch TEXT NOT NULL,
             started_at REAL NOT NULL,
             updated_at REAL NOT NULL,
             msg_count INTEGER NOT NULL
         );
         CREATE INDEX idx_sessions_kind_updated ON sessions(kind, updated_at DESC);
         CREATE INDEX idx_sessions_project_updated ON sessions(project, updated_at DESC);
         CREATE INDEX idx_sessions_updated ON sessions(updated_at DESC);
         CREATE TABLE messages (
             id INTEGER PRIMARY KEY,
             session_id TEXT NOT NULL,
             seq INTEGER NOT NULL,
             role TEXT NOT NULL,
             ts REAL NOT NULL,
             line_no INTEGER NOT NULL,
             title TEXT NOT NULL,
             project TEXT NOT NULL,
             kind TEXT NOT NULL,
             content TEXT NOT NULL
         );
         CREATE INDEX idx_messages_session_seq ON messages(session_id, seq);
         CREATE VIRTUAL TABLE messages_fts USING fts5(
             title,
             project,
             content,
             content='messages',
             content_rowid='id',
             tokenize='unicode61 remove_diacritics 2'
         );
         INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', '1');",
    )
    .map_err(|e| format!("init memory schema: {e}"))?;
    Ok(())
}

fn get_meta_i64(conn: &Connection, key: &str) -> i64 {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| {
        r.get::<_, String>(0)
    })
    .ok()
    .and_then(|s| s.parse::<i64>().ok())
    .unwrap_or(0)
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)",
        params![key, value],
    )
    .map_err(|e| format!("set meta {key}: {e}"))?;
    Ok(())
}

fn delete_session_rows(conn: &Connection, session_id: &str) -> Result<(), String> {
    let ids: Vec<(i64, String, String, String)> = {
        let mut stmt = conn
            .prepare("SELECT id, title, project, content FROM messages WHERE session_id = ?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([session_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(|e| e.to_string())?;
        rows.flatten().collect()
    };
    if !ids.is_empty() {
        let mut fts_del = conn
            .prepare(
                "INSERT INTO messages_fts(messages_fts, rowid, title, project, content) \
                 VALUES('delete', ?1, ?2, ?3, ?4)",
            )
            .map_err(|e| e.to_string())?;
        for (id, title, project, content) in ids {
            fts_del
                .execute(params![id, title, project, content])
                .map_err(|e| format!("fts delete: {e}"))?;
        }
    }
    conn.execute("DELETE FROM messages WHERE session_id = ?1", [session_id])
        .map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM sessions WHERE id = ?1", [session_id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Debug)]
struct ParsedMessage {
    seq: i64,
    role: &'static str,
    ts: f64,
    line_no: usize,
    content: String,
}

#[derive(Debug)]
struct ParsedSession {
    id: String,
    kind: &'static str,
    project: String,
    title: String,
    path: String,
    cwd: String,
    branch: String,
    started_at: f64,
    updated_at: f64,
    messages: Vec<ParsedMessage>,
}

fn upsert_session(conn: &Connection, s: &ParsedSession) -> Result<(), String> {
    delete_session_rows(conn, &s.id)?;
    conn.execute(
        "INSERT INTO sessions(id, kind, project, title, path, cwd, branch, started_at, updated_at, msg_count) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            s.id,
            s.kind,
            s.project,
            s.title,
            s.path,
            s.cwd,
            s.branch,
            s.started_at,
            s.updated_at,
            s.messages.len() as i64
        ],
    )
    .map_err(|e| format!("insert session: {e}"))?;

    let mut ins_msg = conn
        .prepare_cached(
            "INSERT INTO messages(session_id, seq, role, ts, line_no, title, project, kind, content) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .map_err(|e| e.to_string())?;
    let mut ins_fts = conn
        .prepare_cached(
            "INSERT INTO messages_fts(rowid, title, project, content) VALUES (?1, ?2, ?3, ?4)",
        )
        .map_err(|e| e.to_string())?;

    for m in &s.messages {
        ins_msg
            .execute(params![
                s.id,
                m.seq,
                m.role,
                m.ts,
                m.line_no as i64,
                s.title,
                s.project,
                s.kind,
                m.content
            ])
            .map_err(|e| format!("insert message: {e}"))?;
        let rowid = conn.last_insert_rowid();
        ins_fts
            .execute(params![rowid, s.title, s.project, m.content])
            .map_err(|e| format!("insert fts: {e}"))?;
    }
    Ok(())
}

/// Runs an incremental (or full) index pass using default `paths::memory_db()`.
pub fn index(cfg: &MemoryConfig, full: bool) -> Result<IndexSummary, String> {
    let summary = index_to(cfg, &paths::memory_db(), full)?;
    let _ = write_meta(
        &paths::memory_meta(),
        &MemoryMeta {
            sessions: summary.sessions,
            messages: summary.messages,
            indexed_at: Some(summary.indexed_at),
            problem: None,
        },
    );
    Ok(summary)
}

/// Runs an incremental (or full) index pass into `db_path`.
pub fn index_to(cfg: &MemoryConfig, db_path: &Path, full: bool) -> Result<IndexSummary, String> {
    let started = Instant::now();
    if full && db_path.exists() {
        let _ = fs::remove_file(db_path);
        let _ = fs::remove_file(db_path.with_extension("sqlite-wal"));
        let _ = fs::remove_file(db_path.with_extension("sqlite-shm"));
    }
    let mut conn = open_rw(db_path)?;

    let existing_sources: HashMap<String, (i64, i64, i64, String)> = {
        let mut stmt = conn
            .prepare("SELECT path, mtime_ns, size, ino, session_id FROM sources")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            })
            .map_err(|e| e.to_string())?;
        rows.flatten().collect()
    };

    let mut seen_paths = HashSet::with_capacity(existing_sources.len());
    let mut files_indexed = 0usize;
    let mut files_skipped = 0usize;
    let mut files_pruned = 0usize;

    // 1. Claude Code transcripts
    for raw_root in &cfg.claude_roots {
        let root = paths::expand(raw_root);
        if !root.is_dir() {
            continue;
        }
        let kind = if raw_root.contains("claude-work") {
            "claude-work"
        } else {
            "claude"
        };
        let files = collect_claude_files(&root);
        for (path, proj_dir_name) in files {
            let path_s = path.display().to_string();
            seen_paths.insert(path_s.clone());
            let Ok((mtime_ns, size, ino)) = file_stamp(&path) else {
                continue;
            };
            if let Some(&(em, es, ei, _)) = existing_sources.get(&path_s)
                && em == mtime_ns
                && es == size
                && ei == ino
            {
                files_skipped += 1;
                continue;
            }
            if let Some(session) = parse_claude_file(&path, kind, &proj_dir_name, mtime_ns) {
                let tx = conn.transaction().map_err(|e| e.to_string())?;
                upsert_session(&tx, &session)?;
                tx.execute(
                    "INSERT OR REPLACE INTO sources(path, kind, mtime_ns, size, ino, session_id) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![path_s, kind, mtime_ns, size, ino, session.id],
                )
                .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
                files_indexed += 1;
            } else {
                let tx = conn.transaction().map_err(|e| e.to_string())?;
                if let Some((_, _, _, old_sid)) = existing_sources.get(&path_s) {
                    delete_session_rows(&tx, old_sid)?;
                }
                tx.execute(
                    "INSERT OR REPLACE INTO sources(path, kind, mtime_ns, size, ino, session_id) \
                     VALUES (?1, ?2, ?3, ?4, ?5, '')",
                    params![path_s, kind, mtime_ns, size, ino],
                )
                .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
                files_skipped += 1;
            }
        }
    }

    // 2. Antigravity transcripts (skip transcript_full.jsonl*)
    let ag_root = paths::expand(&cfg.antigravity_root);
    if ag_root.is_dir() {
        for (path, conv_id) in collect_antigravity_files(&ag_root) {
            let path_s = path.display().to_string();
            seen_paths.insert(path_s.clone());
            let Ok((mtime_ns, size, ino)) = file_stamp(&path) else {
                continue;
            };
            if let Some(&(em, es, ei, _)) = existing_sources.get(&path_s)
                && em == mtime_ns
                && es == size
                && ei == ino
            {
                files_skipped += 1;
                continue;
            }
            if let Some(session) = parse_antigravity_file(&path, &conv_id, mtime_ns) {
                let tx = conn.transaction().map_err(|e| e.to_string())?;
                upsert_session(&tx, &session)?;
                tx.execute(
                    "INSERT OR REPLACE INTO sources(path, kind, mtime_ns, size, ino, session_id) \
                     VALUES (?1, 'antigravity', ?2, ?3, ?4, ?5)",
                    params![path_s, mtime_ns, size, ino, session.id],
                )
                .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
                files_indexed += 1;
            } else {
                let tx = conn.transaction().map_err(|e| e.to_string())?;
                if let Some((_, _, _, old_sid)) = existing_sources.get(&path_s) {
                    delete_session_rows(&tx, old_sid)?;
                }
                tx.execute(
                    "INSERT OR REPLACE INTO sources(path, kind, mtime_ns, size, ino, session_id) \
                     VALUES (?1, 'antigravity', ?2, ?3, ?4, '')",
                    params![path_s, mtime_ns, size, ino],
                )
                .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
                files_skipped += 1;
            }
        }
    }

    // 3. Prune deleted source files
    for (old_path, (_, _, _, old_sid)) in &existing_sources {
        if !seen_paths.contains(old_path) {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            if !old_sid.is_empty() {
                delete_session_rows(&tx, old_sid)?;
            }
            tx.execute("DELETE FROM sources WHERE path = ?1", [old_path])
                .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            files_pruned += 1;
        }
    }

    // 4. T3 statev2.sqlite (read-only batched reads so live T3 is never locked)
    let mut t3_rows_indexed = 0usize;
    let t3_path = paths::expand(&cfg.t3_db);
    if t3_path.is_file() {
        match index_t3_db(&mut conn, &t3_path) {
            Ok(n) => t3_rows_indexed = n,
            Err(e) => {
                // Keep file-indexed sources intact; surface warning only if caller logs it.
                eprintln!("concourse memory: T3 db skipped: {e}");
            }
        }
    }

    let now = time::now();
    set_meta(&conn, "indexed_at", &format!("{now:.3}"))?;
    let sessions: usize = conn
        .query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as usize;
    let messages: usize = conn
        .query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as usize;

    Ok(IndexSummary {
        sessions,
        messages,
        files_indexed,
        files_skipped,
        files_pruned,
        t3_rows_indexed,
        indexed_at: now,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn file_stamp(path: &Path) -> Result<(i64, i64, i64), std::io::Error> {
    let meta = fs::metadata(path)?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos().min(i64::MAX as u128) as i64);
    let size = meta.len().min(i64::MAX as u64) as i64;
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        meta.ino() as i64
    };
    #[cfg(not(unix))]
    let ino = 0i64;
    Ok((mtime_ns, size, ino))
}

fn is_jsonl_or_zst(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.ends_with(".jsonl") || name.ends_with(".jsonl.zst")
}

fn collect_claude_files(root: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let Ok(proj_dirs) = fs::read_dir(root) else {
        return out;
    };
    for ent in proj_dirs.flatten() {
        let p = ent.path();
        if !p.is_dir() {
            continue;
        }
        let proj_name = ent.file_name().to_string_lossy().into_owned();
        let Ok(kids) = fs::read_dir(&p) else {
            continue;
        };
        for kid in kids.flatten() {
            let kp = kid.path();
            let Ok(ft) = kid.file_type() else {
                continue;
            };
            if ft.is_file() && is_jsonl_or_zst(&kp) {
                out.push((kp, proj_name.clone()));
            } else if ft.is_dir() {
                let sub = kp.join("subagents");
                if let Ok(subs) = fs::read_dir(&sub) {
                    for s in subs.flatten() {
                        let sp = s.path();
                        if s.file_type().is_ok_and(|t| t.is_file()) && is_jsonl_or_zst(&sp) {
                            out.push((sp, proj_name.clone()));
                        }
                    }
                }
            }
        }
    }
    out
}

fn collect_antigravity_files(root: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let Ok(top) = fs::read_dir(root) else {
        return out;
    };
    for ent in top.flatten() {
        let p = ent.path();
        if !p.is_dir() {
            continue;
        }
        // Real layout: <root>/<account>/antigravity-acp/brain/<conv-id>/.system_generated/logs/transcript.jsonl[.zst]
        let brain = p.join("antigravity-acp").join("brain");
        if brain.is_dir() {
            collect_ag_brain_dir(&brain, &mut out);
        }
        // Direct fixture layout: <root>/<conv-id>/.system_generated/logs/transcript.jsonl[.zst]
        let direct_logs = p.join(".system_generated").join("logs");
        if direct_logs.is_dir() {
            let conv_id = ent.file_name().to_string_lossy().into_owned();
            push_ag_transcript(&direct_logs, &conv_id, &mut out);
        }
    }
    out
}

fn collect_ag_brain_dir(brain: &Path, out: &mut Vec<(PathBuf, String)>) {
    let Ok(convs) = fs::read_dir(brain) else {
        return;
    };
    for conv in convs.flatten() {
        let cp = conv.path();
        if !cp.is_dir() {
            continue;
        }
        let conv_id = conv.file_name().to_string_lossy().into_owned();
        let logs = cp.join(".system_generated").join("logs");
        if logs.is_dir() {
            push_ag_transcript(&logs, &conv_id, out);
        }
    }
}

fn push_ag_transcript(logs_dir: &Path, conv_id: &str, out: &mut Vec<(PathBuf, String)>) {
    for name in ["transcript.jsonl", "transcript.jsonl.zst"] {
        let p = logs_dir.join(name);
        if p.is_file() {
            out.push((p, conv_id.to_string()));
        }
    }
}

fn open_jsonl_reader(path: &Path) -> Result<Box<dyn BufRead>, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    if path.extension().and_then(|e| e.to_str()) == Some("zst") {
        let decoder = ruzstd::decoding::StreamingDecoder::new(file)
            .map_err(|e| format!("zstd {}: {e}", path.display()))?;
        Ok(Box::new(BufReader::with_capacity(64 * 1024, decoder)))
    } else {
        Ok(Box::new(BufReader::with_capacity(64 * 1024, file)))
    }
}

/// Reads one line up to `max_bytes`, discarding the rest of an oversized line
/// so a huge base64 blob never blows up memory.
fn read_line_capped(reader: &mut dyn BufRead, buf: &mut Vec<u8>, max_bytes: usize) -> usize {
    buf.clear();
    let mut total = 0usize;
    loop {
        let Ok(avail) = reader.fill_buf() else {
            return total;
        };
        if avail.is_empty() {
            return total;
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            let room = max_bytes.saturating_sub(buf.len());
            if room > 0 {
                let copy = take.min(room);
                buf.extend_from_slice(&avail[..copy]);
            }
            reader.consume(take);
            total += take;
            return total;
        }
        let n = avail.len();
        let room = max_bytes.saturating_sub(buf.len());
        if room > 0 {
            let copy = n.min(room);
            buf.extend_from_slice(&avail[..copy]);
        }
        reader.consume(n);
        total += n;
    }
}

fn project_from_claude_dir(dir_name: &str) -> String {
    if let Some(pos) = dir_name.find("-Sites-") {
        let rest = &dir_name[pos + "-Sites-".len()..];
        if !rest.is_empty() {
            return rest.to_string();
        }
    }
    if let Some(pos) = dir_name.find("--t3-scratch-") {
        let rest = &dir_name[pos + "--t3-scratch-".len()..];
        if !rest.is_empty() {
            return "scratch".to_string();
        }
    }
    dir_name.rsplit('-').next().unwrap_or(dir_name).to_string()
}

fn project_from_cwd(cwd: &str, fallback_dir: &str) -> String {
    let trimmed = cwd.trim_end_matches('/');
    if !trimmed.is_empty() {
        if let Some(pos) = trimmed.find("/.t3/scratch/") {
            let _ = pos;
            return "scratch".to_string();
        }
        if let Some(pos) = trimmed.find("/.t3/worktrees/") {
            let rest = &trimmed[pos + "/.t3/worktrees/".len()..];
            if let Some(repo) = rest.split('/').next().filter(|s| !s.is_empty()) {
                return repo.to_string();
            }
        }
        if let Some(base) = trimmed.rsplit('/').next().filter(|s| !s.is_empty()) {
            return base.to_string();
        }
    }
    project_from_claude_dir(fallback_dir)
}

fn extract_claude_content(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Value::Array(arr) => {
            let mut parts = Vec::new();
            for item in arr {
                if let Some(obj) = item.as_object()
                    && obj.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(t) = obj.get("text").and_then(Value::as_str)
                {
                    let trimmed = t.trim();
                    if !trimmed.is_empty() {
                        parts.push(trimmed);
                    }
                }
            }
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("\n"))
            }
        }
        _ => None,
    }
}

fn parse_claude_file(
    path: &Path,
    kind: &'static str,
    proj_dir_name: &str,
    mtime_ns: i64,
) -> Option<ParsedSession> {
    let mut reader = open_jsonl_reader(path).ok()?;
    let mut raw = Vec::with_capacity(8192);
    let mut session_id = String::new();
    let mut cwd = String::new();
    let mut branch = String::new();
    let mut custom_title = String::new();
    let mut ai_title = String::new();
    let mut first_user = String::new();
    let mut started_at = f64::MAX;
    let mut updated_at = 0.0f64;
    let mut messages = Vec::new();
    let mut line_no = 0usize;
    let mut seq = 0i64;
    let file_mtime_s = (mtime_ns as f64) * 1e-9;

    loop {
        let n = read_line_capped(&mut *reader, &mut raw, MAX_LINE_BYTES);
        if n == 0 {
            break;
        }
        line_no += 1;
        // Skip oversized lines (typically base64 image payloads) after counting them.
        if raw.len() >= MAX_LINE_BYTES {
            continue;
        }
        let Ok(line) = std::str::from_utf8(&raw) else {
            continue;
        };
        let is_user = line.contains("\"type\":\"user\"") || line.contains("\"type\": \"user\"");
        let is_asst =
            line.contains("\"type\":\"assistant\"") || line.contains("\"type\": \"assistant\"");
        let is_title = line.contains("custom-title") || line.contains("ai-title");
        if !is_user && !is_asst && !is_title {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(typ) = obj.get("type").and_then(Value::as_str) else {
            continue;
        };
        if session_id.is_empty()
            && let Some(sid) = obj.get("sessionId").and_then(Value::as_str)
            && !sid.is_empty()
        {
            session_id = sid.to_string();
        }
        match typ {
            "custom-title" => {
                if let Some(t) = obj
                    .get("customTitle")
                    .or_else(|| obj.get("title"))
                    .and_then(Value::as_str)
                    && !t.trim().is_empty()
                {
                    custom_title = t.trim().to_string();
                }
            }
            "ai-title" => {
                if let Some(t) = obj
                    .get("aiTitle")
                    .or_else(|| obj.get("title"))
                    .and_then(Value::as_str)
                    && !t.trim().is_empty()
                {
                    ai_title = t.trim().to_string();
                }
            }
            "user" | "assistant" => {
                if cwd.is_empty()
                    && let Some(c) = obj.get("cwd").and_then(Value::as_str)
                {
                    cwd = c.to_string();
                }
                if branch.is_empty()
                    && let Some(b) = obj.get("gitBranch").and_then(Value::as_str)
                {
                    branch = b.to_string();
                }
                let Some(msg) = obj.get("message") else {
                    continue;
                };
                let Some(content_val) = msg.get("content") else {
                    continue;
                };
                let Some(mut content) = extract_claude_content(content_val) else {
                    continue;
                };
                // Skip harness XML wrappers that carry no searchable user prose.
                if typ == "user" {
                    content = strip_user_boilerplate(&content);
                    if content.is_empty() {
                        continue;
                    }
                    if first_user.is_empty() {
                        first_user = crate::text::one_line(&content, 80);
                    }
                }
                let content = truncate_utf8(&content, MAX_CONTENT_CHARS);
                let ts = obj
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(parse_rfc3339)
                    .unwrap_or(file_mtime_s);
                started_at = started_at.min(ts);
                updated_at = updated_at.max(ts);
                let role = if typ == "user" { "user" } else { "assistant" };
                messages.push(ParsedMessage {
                    seq,
                    role,
                    ts,
                    line_no,
                    content,
                });
                seq += 1;
            }
            _ => {}
        }
    }

    if messages.is_empty() {
        return None;
    }
    if session_id.is_empty() {
        let stem = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("session")
            .trim_end_matches(".zst")
            .trim_end_matches(".jsonl");
        session_id = stem.to_string();
    }
    // Distinguish subagent files sharing parent sessionId so they don't overwrite each other.
    let is_subagent = path.components().any(|c| c.as_os_str() == "subagents");
    let final_id = if is_subagent {
        let stem = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("sub")
            .trim_end_matches(".zst")
            .trim_end_matches(".jsonl");
        format!("{kind}:sub:{stem}")
    } else {
        format!("{kind}:{session_id}")
    };
    let title = if !custom_title.is_empty() {
        custom_title
    } else if !ai_title.is_empty() {
        ai_title
    } else if !first_user.is_empty() {
        first_user
    } else {
        session_id.clone()
    };
    let project = project_from_cwd(&cwd, proj_dir_name);
    if started_at == f64::MAX {
        started_at = file_mtime_s;
    }
    if updated_at == 0.0 {
        updated_at = file_mtime_s;
    }
    Some(ParsedSession {
        id: final_id,
        kind,
        project,
        title,
        path: path.display().to_string(),
        cwd,
        branch,
        started_at,
        updated_at,
        messages,
    })
}

fn parse_antigravity_file(path: &Path, conv_id: &str, mtime_ns: i64) -> Option<ParsedSession> {
    let mut reader = open_jsonl_reader(path).ok()?;
    let mut raw = Vec::with_capacity(8192);
    let mut first_user = String::new();
    let mut project = String::new();
    let mut started_at = f64::MAX;
    let mut updated_at = 0.0f64;
    let mut messages = Vec::new();
    let mut line_no = 0usize;
    let mut seq = 0i64;
    let file_mtime_s = (mtime_ns as f64) * 1e-9;

    loop {
        let n = read_line_capped(&mut *reader, &mut raw, MAX_LINE_BYTES);
        if n == 0 {
            break;
        }
        line_no += 1;
        if raw.len() >= MAX_LINE_BYTES {
            continue;
        }
        let Ok(line) = std::str::from_utf8(&raw) else {
            continue;
        };
        let is_user = line.contains("USER_INPUT");
        let is_plan = line.contains("PLANNER_RESPONSE");
        if project.is_empty()
            && let Some(p) = infer_sites_project(line)
        {
            project = p;
        }
        if !is_user && !is_plan {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(typ) = obj.get("type").and_then(Value::as_str) else {
            continue;
        };
        if typ != "USER_INPUT" && typ != "PLANNER_RESPONSE" {
            continue;
        }
        let Some(raw_content) = obj.get("content").and_then(Value::as_str) else {
            continue;
        };
        let cleaned = if typ == "USER_INPUT" {
            strip_user_boilerplate(raw_content)
        } else {
            raw_content.trim().to_string()
        };
        if cleaned.is_empty() {
            continue;
        }
        if project.is_empty()
            && let Some(p) = infer_sites_project(&cleaned)
        {
            project = p;
        }
        if typ == "USER_INPUT" && first_user.is_empty() {
            first_user = crate::text::one_line(&cleaned, 80);
        }
        let content = truncate_utf8(&cleaned, MAX_CONTENT_CHARS);
        let ts = obj
            .get("created_at")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339)
            .unwrap_or(file_mtime_s);
        started_at = started_at.min(ts);
        updated_at = updated_at.max(ts);
        let role = if typ == "USER_INPUT" {
            "user"
        } else {
            "assistant"
        };
        messages.push(ParsedMessage {
            seq,
            role,
            ts,
            line_no,
            content,
        });
        seq += 1;
    }

    if messages.is_empty() {
        return None;
    }
    if project.is_empty() {
        project = "antigravity".to_string();
    }
    let title = if !first_user.is_empty() {
        first_user
    } else {
        conv_id.to_string()
    };
    if started_at == f64::MAX {
        started_at = file_mtime_s;
    }
    if updated_at == 0.0 {
        updated_at = file_mtime_s;
    }
    Some(ParsedSession {
        id: format!("antigravity:{conv_id}"),
        kind: "antigravity",
        project,
        title,
        path: path.display().to_string(),
        cwd: String::new(),
        branch: String::new(),
        started_at,
        updated_at,
        messages,
    })
}

fn infer_sites_project(text: &str) -> Option<String> {
    let idx = text.find("/Sites/")?;
    let rest = &text[idx + "/Sites/".len()..];
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '.')
        .collect();
    let name = name.trim_matches('.');
    (!name.is_empty() && name.len() <= 64).then(|| name.to_string())
}

/// Strips T3 / harness XML wrappers from a user message so FTS5 and snippets
/// show what the human actually asked.
pub fn strip_user_boilerplate(input: &str) -> String {
    let mut s = input;
    if let Some(start) = s.find("<user_request>") {
        let after = &s[start + "<user_request>".len()..];
        let body = after
            .find("</user_request>")
            .map_or(after, |end| &after[..end]);
        return body.trim().to_string();
    }
    let mut out = String::with_capacity(s.len());
    for tag in [
        ("t3_code_instructions", "</t3_code_instructions>"),
        ("runtime_info", "</runtime_info>"),
        ("ADDITIONAL_METADATA", "</ADDITIONAL_METADATA>"),
        ("USER_SETTINGS_CHANGE", "</USER_SETTINGS_CHANGE>"),
        ("system-reminder", "</system-reminder>"),
    ] {
        let open = format!("<{}>", tag.0);
        if let Some(i) = s.find(&open) {
            out.push_str(&s[..i]);
            if let Some(end) = s[i..].find(tag.1) {
                s = &s[i + end + tag.1.len()..];
            } else {
                s = "";
            }
        }
    }
    out.push_str(s);
    out.replace("<USER_REQUEST>", "")
        .replace("</USER_REQUEST>", "")
        .trim()
        .to_string()
}

fn percent_encode_uri_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len() + 8);
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                out.push(hex_digit(b >> 4));
                out.push(hex_digit(b & 0x0f));
            }
        }
    }
    out
}

fn hex_digit(v: u8) -> char {
    match v {
        0..=9 => (b'0' + v) as char,
        _ => (b'A' + (v - 10)) as char,
    }
}

fn open_t3_readonly(t3_path: &Path) -> Result<Connection, String> {
    let encoded = percent_encode_uri_path(t3_path);
    let uri = format!("file:{encoded}?mode=ro");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    match Connection::open_with_flags(&uri, flags) {
        Ok(conn) => {
            let _ = conn.execute_batch(
                "PRAGMA query_only = ON;
                 PRAGMA busy_timeout = 2000;
                 PRAGMA cache_size = -2000;",
            );
            Ok(conn)
        }
        Err(_) => {
            let imm_uri = format!("file:{encoded}?mode=ro&immutable=1");
            let conn = Connection::open_with_flags(&imm_uri, flags)
                .map_err(|e| format!("open {}: {e}", t3_path.display()))?;
            let _ = conn.execute_batch("PRAGMA query_only = ON; PRAGMA cache_size = -2000;");
            Ok(conn)
        }
    }
}

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |_| Ok(()),
    )
    .is_ok()
}

struct T3ThreadMeta {
    title: String,
    project: String,
    cwd: String,
    branch: String,
}

fn index_t3_db(conn: &mut Connection, t3_path: &Path) -> Result<usize, String> {
    let t3 = open_t3_readonly(t3_path)?;
    let mut projects: HashMap<String, (String, String)> = HashMap::new();
    if table_exists(&t3, "projection_projects")
        && let Ok(mut stmt) =
            t3.prepare("SELECT project_id, title, workspace_root FROM projection_projects")
        && let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (
                    r.get::<_, String>(1).unwrap_or_default(),
                    r.get::<_, String>(2).unwrap_or_default(),
                ),
            ))
        })
    {
        for (pid, info) in rows.flatten() {
            projects.insert(pid, info);
        }
    }

    let mut total_inserted = 0usize;

    // v2 schema (active T3 Code schema)
    if table_exists(&t3, "orchestration_v2_projection_messages")
        && table_exists(&t3, "orchestration_v2_projection_threads")
    {
        let mut cursor = get_meta_i64(conn, "last_t3_v2_rowid");
        let mut thread_cache: HashMap<String, T3ThreadMeta> = HashMap::new();
        loop {
            let batch: Vec<(i64, String, String, String, String, i64)> = {
                let mut stmt = t3
                    .prepare(
                        "SELECT m.rowid, m.thread_id, m.role, m.created_at, \
                                COALESCE(NULLIF(m.search_text, ''), \
                                         CASE WHEN json_valid(m.payload_json) THEN json_extract(m.payload_json, '$.text') ELSE '' END, \
                                         ''), \
                                m.streaming \
                         FROM orchestration_v2_projection_messages m \
                         WHERE m.rowid > ?1 \
                         ORDER BY m.rowid ASC \
                         LIMIT ?2",
                    )
                    .map_err(|e| format!("prepare t3 v2 query: {e}"))?;
                let rows = stmt
                    .query_map(params![cursor, T3_BATCH_SIZE], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2).unwrap_or_default(),
                            r.get::<_, String>(3).unwrap_or_default(),
                            r.get::<_, String>(4).unwrap_or_default(),
                            r.get::<_, i64>(5).unwrap_or(0),
                        ))
                    })
                    .map_err(|e| format!("query t3 v2 batch: {e}"))?;
                rows.flatten().collect()
            };
            if batch.is_empty() {
                break;
            }
            let mut stopped_at_streaming = false;
            let mut max_rowid = cursor;
            let mut prepared: Vec<(String, String, f64, String)> = Vec::with_capacity(batch.len());
            for (rowid, tid, role, created_at, raw_text, streaming) in &batch {
                if *streaming != 0 {
                    stopped_at_streaming = true;
                    break;
                }
                max_rowid = *rowid;
                if role != "user" && role != "assistant" {
                    continue;
                }
                let cleaned = if role == "user" {
                    strip_user_boilerplate(raw_text)
                } else {
                    raw_text.trim().to_string()
                };
                if cleaned.is_empty() {
                    continue;
                }
                let ts = parse_rfc3339(created_at).unwrap_or_else(time::now);
                prepared.push((
                    tid.clone(),
                    role.clone(),
                    ts,
                    truncate_utf8(&cleaned, MAX_CONTENT_CHARS),
                ));
            }
            // Fetch metadata for any newly seen threads in this batch.
            for (tid, _, _, _) in &prepared {
                if !thread_cache.contains_key(tid) {
                    let meta = load_t3_v2_thread(&t3, tid, &projects);
                    thread_cache.insert(tid.clone(), meta);
                }
            }
            if !prepared.is_empty() {
                let tx = conn.transaction().map_err(|e| e.to_string())?;
                for (tid, role, ts, content) in prepared {
                    let sid = format!("t3:{tid}");
                    let meta = thread_cache.get(&tid).unwrap();
                    let next_seq: i64 = tx
                        .query_row(
                            "SELECT COALESCE(MAX(seq) + 1, 0) FROM messages WHERE session_id = ?1",
                            [&sid],
                            |r| r.get(0),
                        )
                        .unwrap_or(0);
                    let exists: bool = tx
                        .query_row("SELECT 1 FROM sessions WHERE id = ?1", [&sid], |_| Ok(()))
                        .is_ok();
                    if !exists {
                        tx.execute(
                            "INSERT INTO sessions(id, kind, project, title, path, cwd, branch, started_at, updated_at, msg_count) \
                             VALUES (?1, 't3', ?2, ?3, ?4, ?5, ?6, ?7, ?7, 1)",
                            params![sid, meta.project, meta.title, tid, meta.cwd, meta.branch, ts],
                        )
                        .map_err(|e| format!("insert t3 session: {e}"))?;
                    } else {
                        tx.execute(
                            "UPDATE sessions SET title = ?2, project = ?3, updated_at = MAX(updated_at, ?4), \
                             msg_count = msg_count + 1 WHERE id = ?1",
                            params![sid, meta.title, meta.project, ts],
                        )
                        .map_err(|e| format!("update t3 session: {e}"))?;
                    }
                    tx.execute(
                        "INSERT INTO messages(session_id, seq, role, ts, line_no, title, project, kind, content) \
                         VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, 't3', ?7)",
                        params![sid, next_seq, role, ts, meta.title, meta.project, content],
                    )
                    .map_err(|e| format!("insert t3 msg: {e}"))?;
                    let msg_rowid = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO messages_fts(rowid, title, project, content) VALUES (?1, ?2, ?3, ?4)",
                        params![msg_rowid, meta.title, meta.project, content],
                    )
                    .map_err(|e| format!("insert t3 fts: {e}"))?;
                    total_inserted += 1;
                }
                set_meta(&tx, "last_t3_v2_rowid", &max_rowid.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
            } else if max_rowid > cursor {
                set_meta(conn, "last_t3_v2_rowid", &max_rowid.to_string())?;
            }
            cursor = max_rowid;
            if stopped_at_streaming || (batch.len() as i64) < T3_BATCH_SIZE {
                break;
            }
        }
    }

    // Legacy v1 schema fallback (reads only messages not already covered by v2)
    if table_exists(&t3, "projection_thread_messages") && table_exists(&t3, "projection_threads") {
        let mut cursor = get_meta_i64(conn, "last_t3_v1_rowid");
        let mut thread_cache: HashMap<String, T3ThreadMeta> = HashMap::new();
        loop {
            let batch: Vec<(i64, String, String, String, String, i64)> = {
                let mut stmt = t3
                    .prepare(
                        "SELECT rowid, thread_id, role, created_at, text, is_streaming \
                         FROM projection_thread_messages \
                         WHERE rowid > ?1 \
                         ORDER BY rowid ASC \
                         LIMIT ?2",
                    )
                    .map_err(|e| format!("prepare t3 v1 query: {e}"))?;
                let rows = stmt
                    .query_map(params![cursor, T3_BATCH_SIZE], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2).unwrap_or_default(),
                            r.get::<_, String>(3).unwrap_or_default(),
                            r.get::<_, String>(4).unwrap_or_default(),
                            r.get::<_, i64>(5).unwrap_or(0),
                        ))
                    })
                    .map_err(|e| format!("query t3 v1 batch: {e}"))?;
                rows.flatten().collect()
            };
            if batch.is_empty() {
                break;
            }
            let mut stopped_at_streaming = false;
            let mut max_rowid = cursor;
            let mut prepared: Vec<(String, String, f64, String)> = Vec::new();
            for (rowid, tid, role, created_at, raw_text, streaming) in &batch {
                if *streaming != 0 {
                    stopped_at_streaming = true;
                    break;
                }
                max_rowid = *rowid;
                if role != "user" && role != "assistant" {
                    continue;
                }
                let cleaned = if role == "user" {
                    strip_user_boilerplate(raw_text)
                } else {
                    raw_text.trim().to_string()
                };
                if cleaned.is_empty() {
                    continue;
                }
                let ts = parse_rfc3339(created_at).unwrap_or_else(time::now);
                prepared.push((
                    tid.clone(),
                    role.clone(),
                    ts,
                    truncate_utf8(&cleaned, MAX_CONTENT_CHARS),
                ));
            }
            for (tid, _, _, _) in &prepared {
                if !thread_cache.contains_key(tid) {
                    thread_cache.insert(tid.clone(), load_t3_v1_thread(&t3, tid, &projects));
                }
            }
            if !prepared.is_empty() {
                let tx = conn.transaction().map_err(|e| e.to_string())?;
                for (tid, role, ts, content) in prepared {
                    let sid = format!("t3v1:{tid}");
                    // Skip if the same thread id is already indexed under v2.
                    let v2_sid = format!("t3:{tid}");
                    let in_v2: bool = tx
                        .query_row(
                            "SELECT 1 FROM sessions WHERE id = ?1",
                            [&v2_sid],
                            |_| Ok(()),
                        )
                        .is_ok();
                    if in_v2 {
                        continue;
                    }
                    let meta = thread_cache.get(&tid).unwrap();
                    let next_seq: i64 = tx
                        .query_row(
                            "SELECT COALESCE(MAX(seq) + 1, 0) FROM messages WHERE session_id = ?1",
                            [&sid],
                            |r| r.get(0),
                        )
                        .unwrap_or(0);
                    let exists: bool = tx
                        .query_row("SELECT 1 FROM sessions WHERE id = ?1", [&sid], |_| Ok(()))
                        .is_ok();
                    if !exists {
                        tx.execute(
                            "INSERT INTO sessions(id, kind, project, title, path, cwd, branch, started_at, updated_at, msg_count) \
                             VALUES (?1, 't3', ?2, ?3, ?4, ?5, ?6, ?7, ?7, 1)",
                            params![sid, meta.project, meta.title, tid, meta.cwd, meta.branch, ts],
                        )
                        .map_err(|e| e.to_string())?;
                    } else {
                        tx.execute(
                            "UPDATE sessions SET updated_at = MAX(updated_at, ?2), msg_count = msg_count + 1 WHERE id = ?1",
                            params![sid, ts],
                        )
                        .map_err(|e| e.to_string())?;
                    }
                    tx.execute(
                        "INSERT INTO messages(session_id, seq, role, ts, line_no, title, project, kind, content) \
                         VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, 't3', ?7)",
                        params![sid, next_seq, role, ts, meta.title, meta.project, content],
                    )
                    .map_err(|e| e.to_string())?;
                    let msg_rowid = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO messages_fts(rowid, title, project, content) VALUES (?1, ?2, ?3, ?4)",
                        params![msg_rowid, meta.title, meta.project, content],
                    )
                    .map_err(|e| e.to_string())?;
                    total_inserted += 1;
                }
                set_meta(&tx, "last_t3_v1_rowid", &max_rowid.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
            } else if max_rowid > cursor {
                set_meta(conn, "last_t3_v1_rowid", &max_rowid.to_string())?;
            }
            cursor = max_rowid;
            if stopped_at_streaming || (batch.len() as i64) < T3_BATCH_SIZE {
                break;
            }
        }
    }

    Ok(total_inserted)
}

fn load_t3_v2_thread(
    t3: &Connection,
    tid: &str,
    projects: &HashMap<String, (String, String)>,
) -> T3ThreadMeta {
    let row: Option<(String, String, String, String)> = t3
        .query_row(
            "SELECT project_id, title, \
                    COALESCE(CASE WHEN json_valid(payload_json) THEN json_extract(payload_json, '$.worktreePath') ELSE '' END, ''), \
                    COALESCE(CASE WHEN json_valid(payload_json) THEN json_extract(payload_json, '$.branch') ELSE '' END, '') \
             FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [tid],
            |r| {
                Ok((
                    r.get::<_, String>(0).unwrap_or_default(),
                    r.get::<_, String>(1).unwrap_or_default(),
                    r.get::<_, String>(2).unwrap_or_default(),
                    r.get::<_, String>(3).unwrap_or_default(),
                ))
            },
        )
        .ok();
    let Some((pid, title, wt, branch)) = row else {
        return T3ThreadMeta {
            title: tid.to_string(),
            project: "t3".into(),
            cwd: String::new(),
            branch: String::new(),
        };
    };
    let (proj_title, proj_root) = projects.get(&pid).cloned().unwrap_or_default();
    let project = if !proj_title.is_empty() {
        proj_title
    } else if !proj_root.is_empty() {
        project_from_cwd(&proj_root, "t3")
    } else if !wt.is_empty() {
        project_from_cwd(&wt, "t3")
    } else {
        "t3".into()
    };
    let cwd = if !wt.is_empty() { wt } else { proj_root };
    T3ThreadMeta {
        title: if title.is_empty() {
            tid.to_string()
        } else {
            title
        },
        project,
        cwd,
        branch,
    }
}

fn load_t3_v1_thread(
    t3: &Connection,
    tid: &str,
    projects: &HashMap<String, (String, String)>,
) -> T3ThreadMeta {
    let row: Option<(String, String, String, String)> = t3
        .query_row(
            "SELECT project_id, title, COALESCE(worktree_path, ''), COALESCE(branch, '') \
             FROM projection_threads WHERE thread_id = ?1",
            [tid],
            |r| {
                Ok((
                    r.get::<_, String>(0).unwrap_or_default(),
                    r.get::<_, String>(1).unwrap_or_default(),
                    r.get::<_, String>(2).unwrap_or_default(),
                    r.get::<_, String>(3).unwrap_or_default(),
                ))
            },
        )
        .ok();
    let Some((pid, title, wt, branch)) = row else {
        return T3ThreadMeta {
            title: tid.to_string(),
            project: "t3".into(),
            cwd: String::new(),
            branch: String::new(),
        };
    };
    let (proj_title, proj_root) = projects.get(&pid).cloned().unwrap_or_default();
    let project = if !proj_title.is_empty() {
        proj_title
    } else if !proj_root.is_empty() {
        project_from_cwd(&proj_root, "t3")
    } else {
        "t3".into()
    };
    let cwd = if !wt.is_empty() { wt } else { proj_root };
    T3ThreadMeta {
        title: if title.is_empty() {
            tid.to_string()
        } else {
            title
        },
        project,
        cwd,
        branch,
    }
}

/// Returns index statistics for source/project filter chips.
pub fn stats(db_path: &Path) -> MemoryStats {
    let Ok(conn) = open_ro(db_path) else {
        return MemoryStats::default();
    };
    let sessions = conn
        .query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as usize;
    let messages = conn
        .query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as usize;
    let indexed_at = conn
        .query_row("SELECT value FROM meta WHERE key = 'indexed_at'", [], |r| {
            r.get::<_, String>(0)
        })
        .ok()
        .and_then(|s| s.parse::<f64>().ok());

    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT kind, count(*) FROM sessions GROUP BY kind")
        && let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize))
        })
    {
        for (k, c) in rows.flatten() {
            by_kind.insert(k, c);
        }
    }
    let mut projects = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT project, count(*) AS c FROM sessions WHERE project != '' \
         GROUP BY project ORDER BY c DESC, project ASC LIMIT 24",
    ) && let Ok(rows) = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize))
    }) {
        projects = rows.flatten().collect();
    }
    MemoryStats {
        sessions,
        messages,
        by_kind: by_kind.into_iter().collect(),
        projects,
        indexed_at,
    }
}

/// Builds a safe FTS5 MATCH query string that never fails on punctuation.
pub fn fts_query(raw: &str) -> String {
    let mut tokens = Vec::new();
    for part in raw.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if part.is_empty() {
            continue;
        }
        let lower = part.to_lowercase();
        let escaped = lower.replace('"', "\"\"");
        if lower.len() >= 2 {
            tokens.push(format!("\"{escaped}\"*"));
        } else {
            tokens.push(format!("\"{escaped}\""));
        }
    }
    tokens.join(" AND ")
}

/// Searches `memory.sqlite` with sub-100ms FTS5 ranking + recency boost.
pub fn search(
    db_path: &Path,
    query: &MemoryQuery,
    source_filter: MemorySource,
    project_filter: Option<&str>,
    now: f64,
    limit: usize,
) -> Vec<MemoryHit> {
    if limit == 0 {
        return Vec::new();
    }
    let Ok(conn) = open_ro(db_path) else {
        return Vec::new();
    };
    let effective_source = query.source.unwrap_or(source_filter);
    let kinds = effective_source.db_kinds();
    if let Some([]) = kinds {
        return Vec::new();
    }
    let project = query
        .project
        .as_deref()
        .or(project_filter)
        .filter(|s| !s.trim().is_empty());
    let after_ts = query.after_ts;

    let fts = fts_query(&query.text);
    if fts.is_empty() {
        return recent_sessions(&conn, kinds, project, after_ts, limit);
    }

    let mut sql = String::from(
        "SELECT s.id, s.kind, s.project, s.title, s.path, s.cwd, s.branch, \
                m.seq, m.role, m.ts, m.line_no, \
                snippet(messages_fts, 2, char(1), char(2), '...', 24), \
                bm25(messages_fts, 4.0, 2.0, 1.0), s.msg_count \
         FROM messages_fts \
         JOIN messages m ON m.id = messages_fts.rowid \
         JOIN sessions s ON s.id = m.session_id \
         WHERE messages_fts MATCH ?1",
    );
    let mut bind_vals: Vec<rusqlite::types::Value> = vec![fts.into()];
    if let Some(ks) = kinds {
        let placeholders: Vec<String> = ks
            .iter()
            .map(|k| {
                bind_vals.push((*k).to_string().into());
                format!("?{}", bind_vals.len())
            })
            .collect();
        sql.push_str(&format!(" AND s.kind IN ({})", placeholders.join(",")));
    }
    if let Some(proj) = project {
        bind_vals.push(proj.to_lowercase().into());
        sql.push_str(&format!(" AND lower(s.project) = ?{}", bind_vals.len()));
    }
    if let Some(ts) = after_ts {
        bind_vals.push(ts.into());
        sql.push_str(&format!(" AND m.ts >= ?{}", bind_vals.len()));
    }
    let raw_limit = (limit.saturating_mul(6)).clamp(20, 400) as i64;
    bind_vals.push(raw_limit.into());
    sql.push_str(&format!(
        " ORDER BY bm25(messages_fts, 4.0, 2.0, 1.0) ASC LIMIT ?{}",
        bind_vals.len()
    ));

    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    let rows = stmt.query_map(rusqlite::params_from_iter(bind_vals), |r| {
        let bm: f64 = r.get(12)?;
        let ts: f64 = r.get(9)?;
        let age_days = ((now - ts) / 86_400.0).max(0.0);
        let recency = 2.0 / (1.0 + age_days / 14.0);
        let score = (-bm).max(0.0) + recency;
        let snippet: String = r.get(11).unwrap_or_default();
        Ok(MemoryHit {
            session_id: r.get(0)?,
            kind: r.get(1)?,
            project: r.get(2)?,
            title: r.get(3)?,
            path: r.get(4)?,
            cwd: r.get(5)?,
            branch: r.get(6)?,
            seq: r.get(7)?,
            role: r.get(8)?,
            ts,
            line_no: r.get::<_, i64>(10)?.max(0) as usize,
            snippet: snippet.replace(['\n', '\r'], " "),
            score,
            msg_count: r.get::<_, i64>(13)?.max(0) as usize,
        })
    });
    let Ok(rows) = rows else {
        return Vec::new();
    };

    let mut best_by_session: HashMap<String, MemoryHit> = HashMap::new();
    for hit in rows.flatten() {
        match best_by_session.get(&hit.session_id) {
            Some(prev) if prev.score >= hit.score => {}
            _ => {
                best_by_session.insert(hit.session_id.clone(), hit);
            }
        }
    }
    let mut out: Vec<MemoryHit> = best_by_session.into_values().collect();
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.ts.total_cmp(&a.ts))
    });
    out.truncate(limit);
    out
}

fn recent_sessions(
    conn: &Connection,
    kinds: Option<&[&str]>,
    project: Option<&str>,
    after_ts: Option<f64>,
    limit: usize,
) -> Vec<MemoryHit> {
    let mut sql = String::from(
        "SELECT s.id, s.kind, s.project, s.title, s.path, s.cwd, s.branch, \
                COALESCE(m.seq, 0), COALESCE(m.role, 'user'), s.updated_at, COALESCE(m.line_no, 0), \
                COALESCE(substr(m.content, 1, 180), ''), s.msg_count \
         FROM sessions s \
         LEFT JOIN messages m ON m.session_id = s.id AND m.seq = ( \
             SELECT m2.seq FROM messages m2 WHERE m2.session_id = s.id ORDER BY m2.seq ASC LIMIT 1 \
         ) \
         WHERE 1=1",
    );
    let mut bind_vals: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(ks) = kinds {
        let placeholders: Vec<String> = ks
            .iter()
            .map(|k| {
                bind_vals.push((*k).to_string().into());
                format!("?{}", bind_vals.len())
            })
            .collect();
        sql.push_str(&format!(" AND s.kind IN ({})", placeholders.join(",")));
    }
    if let Some(proj) = project {
        bind_vals.push(proj.to_lowercase().into());
        sql.push_str(&format!(" AND lower(s.project) = ?{}", bind_vals.len()));
    }
    if let Some(ts) = after_ts {
        bind_vals.push(ts.into());
        sql.push_str(&format!(" AND s.updated_at >= ?{}", bind_vals.len()));
    }
    bind_vals.push((limit as i64).into());
    sql.push_str(&format!(
        " ORDER BY s.updated_at DESC LIMIT ?{}",
        bind_vals.len()
    ));

    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(bind_vals), |r| {
        let snippet: String = r.get(11).unwrap_or_default();
        Ok(MemoryHit {
            session_id: r.get(0)?,
            kind: r.get(1)?,
            project: r.get(2)?,
            title: r.get(3)?,
            path: r.get(4)?,
            cwd: r.get(5)?,
            branch: r.get(6)?,
            seq: r.get(7)?,
            role: r.get(8)?,
            ts: r.get(9)?,
            line_no: r.get::<_, i64>(10)?.max(0) as usize,
            snippet: snippet.replace(['\n', '\r'], " "),
            score: r.get::<_, f64>(9)? / 1e12,
            msg_count: r.get::<_, i64>(12)?.max(0) as usize,
        })
    }) else {
        return Vec::new();
    };
    rows.flatten().collect()
}

/// Loads surrounding messages for full-context preview or copy-for-agent.
pub fn session_context(
    db_path: &Path,
    session_id: &str,
    focus_seq: i64,
    radius: i64,
) -> Vec<ContextMessage> {
    let Ok(conn) = open_ro(db_path) else {
        return Vec::new();
    };
    let lo = focus_seq.saturating_sub(radius.max(0));
    let hi = focus_seq.saturating_add(radius.max(0));
    let Ok(mut stmt) = conn.prepare(
        "SELECT seq, role, ts, line_no, content \
         FROM messages \
         WHERE session_id = ?1 AND seq BETWEEN ?2 AND ?3 \
         ORDER BY seq ASC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map(params![session_id, lo, hi], |r| {
        let seq: i64 = r.get(0)?;
        Ok(ContextMessage {
            seq,
            role: r.get(1)?,
            ts: r.get(2)?,
            line_no: r.get::<_, i64>(3)?.max(0) as usize,
            content: r.get(4)?,
            is_match: seq == focus_seq,
        })
    }) else {
        return Vec::new();
    };
    rows.flatten().collect()
}

/// Formats surrounding turns of a session as plain Markdown for pasting into an agent.
pub fn format_context_for_agent(
    db_path: &Path,
    session_id: &str,
    focus_seq: i64,
) -> Option<String> {
    let turns = session_context(db_path, session_id, focus_seq, 4);
    if turns.is_empty() {
        return None;
    }
    let meta: Option<(String, String, String)> = open_ro(db_path).ok().and_then(|conn| {
        conn.query_row(
            "SELECT kind, project, title FROM sessions WHERE id = ?1",
            [session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok()
    });
    let mut out = String::new();
    if let Some((kind, project, title)) = meta {
        out.push_str(&format!(
            "# {title}\nSource: {kind} | Project: {project}\n\n"
        ));
    }
    for t in turns {
        let role = t.role.to_uppercase();
        let mark = if t.is_match { " (matched)" } else { "" };
        out.push_str(&format!("## {role}{mark}\n{}\n\n", t.content));
    }
    Some(out.trim_end().to_string())
}

/// Strips internal `\x01` / `\x02` highlight markers from a snippet.
pub fn strip_markers(s: &str) -> String {
    s.replace(['\x01', '\x02'], "")
}

/// Pure-Rust UTF-8 truncation at `max_chars` characters.
fn truncate_utf8(s: &str, max_chars: usize) -> String {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}...", &s[..idx]),
        None => s.to_string(),
    }
}

/// Minimal RFC3339 timestamp parser (`YYYY-MM-DDTHH:MM:SS[.fff](Z|+HH:MM|-HH:MM)`).
pub fn parse_rfc3339(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.len() < 19 {
        return parse_iso_date_start(s);
    }
    let b = s.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let min: i64 = s[14..16].parse().ok()?;
    let sec: i64 = s[17..19].parse().ok()?;
    let mut idx = 19usize;
    let mut frac = 0.0f64;
    if idx < b.len() && b[idx] == b'.' {
        idx += 1;
        let start = idx;
        while idx < b.len() && b[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx > start {
            frac = format!("0.{}", &s[start..idx]).parse().unwrap_or(0.0);
        }
    }
    let mut offset_secs = 0i64;
    if idx < b.len() {
        match b[idx] {
            b'Z' | b'z' => {}
            b'+' | b'-' if s.len() >= idx + 6 => {
                let sign = if b[idx] == b'+' { 1 } else { -1 };
                let oh: i64 = s[idx + 1..idx + 3].parse().ok()?;
                let om: i64 = s[idx + 4..idx + 6].parse().ok()?;
                offset_secs = sign * (oh * 3600 + om * 60);
            }
            _ => {}
        }
    }
    let days = days_from_civil(year, month, day)?;
    Some((days * 86_400 + hour * 3600 + min * 60 + sec - offset_secs) as f64 + frac)
}

fn parse_iso_date_start(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let days = days_from_civil(year, month, day)?;
    Some((days * 86_400) as f64)
}

/// Howard Hinnant's civil-to-days conversion (days since 1970-01-01).
fn days_from_civil(y: i64, m: u32, d: u32) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Returns a display-safe short source badge label.
pub fn source_badge(kind: &str) -> &'static str {
    match kind {
        "claude" => "Claude",
        "claude-work" => "Claude Work",
        "antigravity" => "Antigravity",
        "t3" => "T3",
        _ => "Memory",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_inline_memory_filters() {
        let now = 1_800_000_000.0;
        let q = MemoryQuery::parse("project:concourse from:claude after:7d sqlite wal", now);
        assert_eq!(q.project.as_deref(), Some("concourse"));
        assert_eq!(q.source, Some(MemorySource::Claude));
        assert_eq!(q.text, "sqlite wal");
        assert!(
            q.after_ts
                .is_some_and(|ts| (now - ts - 7.0 * 86_400.0).abs() < 2.0)
        );
        let q2 = MemoryQuery::parse("since:2026-12-01 repo:switchyard", now);
        assert_eq!(q2.project.as_deref(), Some("switchyard"));
        assert!(q2.after_ts.is_some());
    }

    #[test]
    fn strips_t3_boilerplate_cleanly() {
        let raw = "<USER_REQUEST>\n<t3_code_instructions>\nLONG RULES\n</t3_code_instructions>\n\n<user_request>\nFix the FTS5 tokenizer\n</user_request><runtime_info>info</runtime_info>\n</USER_REQUEST>";
        assert_eq!(strip_user_boilerplate(raw), "Fix the FTS5 tokenizer");
        let simple = "<USER_REQUEST>\nHello world\n</USER_REQUEST>";
        assert_eq!(strip_user_boilerplate(simple), "Hello world");
    }

    #[test]
    fn indexes_claude_zst_antigravity_and_t3_incrementally() {
        let root = std::env::temp_dir().join(format!("concourse-mem-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let claude_proj = root.join("claude/-home-nate-Sites-concourse");
        let ag_logs = root.join("ag/conv-42/.system_generated/logs");
        fs::create_dir_all(&claude_proj).unwrap();
        fs::create_dir_all(&ag_logs).unwrap();

        // Plain Claude JSONL
        let plain_path = claude_proj.join("sess-1.jsonl");
        let claude_lines = concat!(
            r#"{"type":"custom-title","customTitle":"FTS5 recall plan","sessionId":"sess-1"}"#,
            "\n",
            r#"{"type":"user","sessionId":"sess-1","cwd":"/home/nate/Sites/concourse","gitBranch":"main","timestamp":"2026-12-20T10:00:00Z","message":{"role":"user","content":"Implement incremental zstd indexing"}}"#,
            "\n",
            r#"{"type":"assistant","sessionId":"sess-1","cwd":"/home/nate/Sites/concourse","gitBranch":"main","timestamp":"2026-12-20T10:01:00Z","message":{"role":"assistant","content":[{"type":"text","text":"Using rusqlite bundled with FTS5 unicode61."}]}}"#,
            "\n",
        );
        fs::write(&plain_path, claude_lines).unwrap();

        // Compressed Claude .jsonl.zst (via system zstd binary if present)
        let zst_src = root.join("tmp-zst.jsonl");
        let zst_path = claude_proj.join("sess-2.jsonl.zst");
        let claude_zst_lines = concat!(
            r#"{"type":"user","sessionId":"sess-2","cwd":"/home/nate/Sites/switchyard","timestamp":"2026-12-10T10:00:00Z","message":{"role":"user","content":"Cold transcript mentioning hypercube compression"}}"#,
            "\n",
        );
        fs::write(&zst_src, claude_zst_lines).unwrap();
        let has_zstd = std::process::Command::new("zstd")
            .args(["-q", "-f", "-o"])
            .arg(&zst_path)
            .arg(&zst_src)
            .status()
            .is_ok_and(|s| s.success());
        let _ = fs::remove_file(&zst_src);

        // Antigravity transcript.jsonl (and transcript_full.jsonl which must be skipped)
        let ag_lines = concat!(
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-25T12:00:00Z","content":"<USER_REQUEST><t3_code_instructions>ignore me</t3_code_instructions><user_request>Audit roundhouse nvme wear</user_request></USER_REQUEST>"}"#,
            "\n",
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-12-25T12:00:30Z","content":"Checked /home/nate/Sites/roundhouse smart collector."}"#,
            "\n",
        );
        fs::write(ag_logs.join("transcript.jsonl"), ag_lines).unwrap();
        fs::write(
            ag_logs.join("transcript_full.jsonl"),
            r#"{"step_index":0,"type":"USER_INPUT","content":"SHOULDNEVERMATCHTOKEN"}"#,
        )
        .unwrap();

        // T3 SQLite fixture with v2 schema
        let t3_path = root.join("statev2.sqlite");
        {
            let t3 = Connection::open(&t3_path).unwrap();
            t3.execute_batch(
                "CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, title TEXT, workspace_root TEXT);
                 CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY, project_id TEXT, title TEXT, payload_json TEXT);
                 CREATE TABLE orchestration_v2_projection_messages (message_id TEXT PRIMARY KEY, thread_id TEXT, role TEXT, streaming INTEGER, created_at TEXT, payload_json TEXT, search_text TEXT);
                 INSERT INTO projection_projects VALUES ('p1', 'Waybill', '/home/nate/Sites/waybill');
                 INSERT INTO orchestration_v2_projection_threads VALUES ('t1', 'p1', 'Board polish', '{\"branch\":\"main\",\"worktreePath\":\"/home/nate/Sites/waybill\"}');
                 INSERT INTO orchestration_v2_projection_messages VALUES ('m1', 't1', 'user', 0, '2026-12-28T09:00:00Z', '{\"text\":\"Check kanban rail contrast\"}', 'Check kanban rail contrast');
                 INSERT INTO orchestration_v2_projection_messages VALUES ('m2', 't1', 'assistant', 1, '2026-12-28T09:01:00Z', '{\"text\":\"streaming partial\"}', 'streaming partial');",
            )
            .unwrap();
        }

        let cfg = MemoryConfig {
            enabled: true,
            claude_roots: vec![root.join("claude").display().to_string()],
            antigravity_root: root.join("ag").display().to_string(),
            t3_db: t3_path.display().to_string(),
            ..MemoryConfig::default()
        };
        let db = root.join("memory.sqlite");
        let s1 = index_to(&cfg, &db, false).unwrap();
        let expected_files = if has_zstd { 3 } else { 2 };
        assert_eq!(s1.files_indexed, expected_files, "{s1:?}");
        assert_eq!(s1.t3_rows_indexed, 1, "streaming message must be skipped");

        let now = parse_rfc3339("2026-12-30T00:00:00Z").unwrap();
        let hits = search(
            &db,
            &MemoryQuery::parse("rusqlite", now),
            MemorySource::All,
            None,
            now,
            10,
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].project, "concourse");
        assert_eq!(hits[0].title, "FTS5 recall plan");
        assert!(hits[0].snippet.contains('\x01'));

        if has_zstd {
            let zhits = search(
                &db,
                &MemoryQuery::parse("hypercube", now),
                MemorySource::Claude,
                None,
                now,
                10,
            );
            assert_eq!(zhits.len(), 1);
            assert_eq!(zhits[0].project, "switchyard");
        }

        let aghits = search(
            &db,
            &MemoryQuery::parse("nvme", now),
            MemorySource::Antigravity,
            None,
            now,
            10,
        );
        assert_eq!(aghits.len(), 1);
        assert_eq!(aghits[0].project, "roundhouse");
        assert!(
            search(
                &db,
                &MemoryQuery::parse("SHOULDNEVERMATCHTOKEN", now),
                MemorySource::All,
                None,
                now,
                10
            )
            .is_empty()
        );
        assert!(
            search(
                &db,
                &MemoryQuery::parse("ignore", now),
                MemorySource::Antigravity,
                None,
                now,
                10
            )
            .is_empty()
        );

        let t3hits = search(
            &db,
            &MemoryQuery::parse("kanban", now),
            MemorySource::T3,
            None,
            now,
            10,
        );
        assert_eq!(t3hits.len(), 1);
        assert_eq!(t3hits[0].project, "Waybill");

        let ctx = session_context(&db, &hits[0].session_id, hits[0].seq, 2);
        assert_eq!(ctx.len(), 2);
        assert!(ctx.iter().any(|m| m.is_match && m.role == "assistant"));

        // Second incremental run skips unchanged files.
        let s2 = index_to(&cfg, &db, false).unwrap();
        assert_eq!(s2.files_indexed, 0);
        assert_eq!(s2.files_skipped, expected_files);

        // Delete a file and verify prune removes it from search.
        fs::remove_file(&plain_path).unwrap();
        let s3 = index_to(&cfg, &db, false).unwrap();
        assert_eq!(s3.files_pruned, 1);
        assert!(
            search(
                &db,
                &MemoryQuery::parse("rusqlite", now),
                MemorySource::All,
                None,
                now,
                10
            )
            .is_empty()
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fts_query_escapes_punctuation_safely() {
        assert_eq!(
            fts_query("foo-bar:baz \"qux\" a"),
            "\"foo\"* AND \"bar\"* AND \"baz\"* AND \"qux\"* AND \"a\""
        );
        assert_eq!(fts_query("   !!!  "), "");
    }

    #[test]
    fn v1_streaming_row_stops_cleanly_without_spinning() {
        let root = std::env::temp_dir().join(format!("cc-mem-v1-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let t3_db = root.join("statev2.sqlite");
        let db = root.join("memory.sqlite");
        {
            let c = Connection::open(&t3_db).unwrap();
            c.execute_batch(
                "CREATE TABLE projection_threads (thread_id TEXT, project_id TEXT, title TEXT, branch TEXT);
                 CREATE TABLE projection_thread_messages (thread_id TEXT, role TEXT, created_at TEXT, text TEXT, is_streaming INTEGER);
                 INSERT INTO projection_threads VALUES ('t1', '', 'Legacy', 'main');",
            )
            .unwrap();
            let mut stmt = c
                .prepare("INSERT INTO projection_thread_messages VALUES ('t1', 'assistant', '2026-10-01T00:00:00Z', 'msg', ?1)")
                .unwrap();
            for i in 0..(T3_BATCH_SIZE + 5) {
                let streaming = i64::from(i == 0);
                stmt.execute([streaming]).unwrap();
            }
        }
        let cfg = MemoryConfig {
            enabled: true,
            claude_roots: vec![],
            antigravity_root: String::new(),
            t3_db: t3_db.display().to_string(),
            fresh: 0,
            every: 0,
            private: true,
        };
        let summary = index_to(&cfg, &db, false).unwrap();
        assert_eq!(summary.t3_rows_indexed, 0);
        let _ = fs::remove_dir_all(&root);
    }
}
