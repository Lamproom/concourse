//! Where Concourse keeps things. Each folder can be moved with an
//! environment variable, so a development build leaves the installed one
//! alone: `CONCOURSE_RUNTIME_DIR`, `CONCOURSE_STATE_DIR`,
//! `CONCOURSE_CACHE_DIR` and `CONCOURSE_CONFIG_DIR`.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

const PROGRAM_CACHE_TTL: Duration = Duration::from_secs(15);

struct ProgramCache {
    path_env: OsString,
    home_env: OsString,
    entries: HashMap<String, (PathBuf, Instant)>,
}

fn program_cache() -> &'static RwLock<ProgramCache> {
    static CACHE: OnceLock<RwLock<ProgramCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        RwLock::new(ProgramCache {
            path_env: OsString::new(),
            home_env: OsString::new(),
            entries: HashMap::new(),
        })
    })
}

fn sibling_cache() -> &'static RwLock<HashMap<String, (PathBuf, Instant)>> {
    static CACHE: OnceLock<RwLock<HashMap<String, (PathBuf, Instant)>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn exe_dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        std::env::current_exe()
            .ok()?
            .parent()
            .map(Path::to_path_buf)
    })
    .as_deref()
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn home() -> PathBuf {
    env_dir("HOME").unwrap_or_else(|| PathBuf::from("/"))
}

/// `~/x` to `$HOME/x`; anything else as it is.
pub fn expand(p: &str) -> PathBuf {
    if p == "~" {
        home()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home().join(rest)
    } else {
        PathBuf::from(p)
    }
}

/// `$HOME/x` back to `~/x`, for showing.
pub fn tilde(p: &Path) -> String {
    tilde_with_home(p, &home())
}

/// Like [`tilde`], reusing an already resolved `home` directory.
pub fn tilde_with_home(p: &Path, home: &Path) -> String {
    match p.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

pub fn runtime_dir() -> PathBuf {
    env_dir("CONCOURSE_RUNTIME_DIR").unwrap_or_else(|| {
        env_dir("XDG_RUNTIME_DIR")
            .unwrap_or_else(std::env::temp_dir)
            .join("concourse")
    })
}

pub fn state_dir() -> PathBuf {
    env_dir("CONCOURSE_STATE_DIR").unwrap_or_else(|| {
        env_dir("XDG_STATE_HOME")
            .unwrap_or_else(|| home().join(".local/state"))
            .join("concourse")
    })
}

pub fn cache_dir() -> PathBuf {
    env_dir("CONCOURSE_CACHE_DIR").unwrap_or_else(|| {
        env_dir("XDG_CACHE_HOME")
            .unwrap_or_else(|| home().join(".cache"))
            .join("concourse")
    })
}

pub fn config_dir() -> PathBuf {
    env_dir("CONCOURSE_CONFIG_DIR").unwrap_or_else(|| {
        env_dir("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home().join(".config"))
            .join("concourse")
    })
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn daemon_socket() -> PathBuf {
    runtime_dir().join("daemon.sock")
}

pub fn daemon_lock() -> PathBuf {
    runtime_dir().join("daemon.lock")
}

pub fn board_socket() -> PathBuf {
    runtime_dir().join("board.sock")
}

pub fn board_lock() -> PathBuf {
    runtime_dir().join("board.lock")
}

/// Clipboard recording is paused until the time in this file.
pub fn pause_file() -> PathBuf {
    runtime_dir().join("paused-until")
}

pub fn clip_dir() -> PathBuf {
    state_dir().join("clip")
}

pub fn history_file() -> PathBuf {
    state_dir().join("history.json")
}

pub fn files_index() -> PathBuf {
    cache_dir().join("files.idx")
}

pub fn memory_db() -> PathBuf {
    cache_dir().join("memory.sqlite")
}

pub fn memory_meta() -> PathBuf {
    cache_dir().join("memory.meta.json")
}

pub fn memory_lock() -> PathBuf {
    runtime_dir().join("memory.lock")
}

/// A sibling binary: next to this one when it is there (a ~/.local/bin or
/// target/ install), else by name on PATH.
pub fn sibling(name: &str) -> PathBuf {
    let now = Instant::now();
    if let Ok(cache) = sibling_cache().read()
        && let Some((path, at)) = cache.get(name)
        && now.duration_since(*at) < PROGRAM_CACHE_TTL
        && path.is_file()
    {
        return path.clone();
    }
    let resolved = exe_dir()
        .and_then(|dir| {
            let p = dir.join(name);
            p.exists().then_some(p)
        })
        .unwrap_or_else(|| PathBuf::from(name));
    if resolved.is_absolute()
        && let Ok(mut cache) = sibling_cache().write()
    {
        cache.insert(name.to_string(), (resolved.clone(), now));
    }
    resolved
}

/// A program of another app (yard, waybill): on PATH, else in ~/.local/bin,
/// where the suite installs by hand.
pub fn program(name: &str) -> PathBuf {
    if name.contains('/') {
        return PathBuf::from(name);
    }
    let path_env = std::env::var_os("PATH").unwrap_or_default();
    let home_env = std::env::var_os("HOME").unwrap_or_default();
    let now = Instant::now();
    if let Ok(cache) = program_cache().read()
        && cache.path_env == path_env
        && cache.home_env == home_env
        && let Some((resolved, at)) = cache.entries.get(name)
        && now.duration_since(*at) < PROGRAM_CACHE_TTL
        && resolved.is_file()
    {
        return resolved.clone();
    }
    let home_dir = if home_env.is_empty() {
        PathBuf::from("/")
    } else {
        PathBuf::from(&home_env)
    };
    let resolved = find_program(name, &path_env, &home_dir);
    if resolved.is_absolute()
        && let Ok(mut cache) = program_cache().write()
    {
        if cache.path_env != path_env || cache.home_env != home_env {
            cache.entries.clear();
            cache.path_env = path_env;
            cache.home_env = home_env;
        }
        cache
            .entries
            .insert(name.to_string(), (resolved.clone(), now));
    }
    resolved
}

fn find_program(name: &str, path: &OsStr, home: &Path) -> PathBuf {
    if name.contains('/') {
        return PathBuf::from(name);
    }
    std::env::split_paths(path)
        .chain([home.join(".local/bin")])
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

pub fn have_program(name: &str) -> bool {
    program(name).is_absolute()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The session's PATH has no ~/.local/bin, where the suite installs.
    #[test]
    fn programs_are_found_in_local_bin_too() {
        let home = std::env::temp_dir().join(format!("concourse-paths-{}", std::process::id()));
        let (bin, local) = (home.join("bin"), home.join(".local/bin"));
        for (dir, name) in [(&bin, "both"), (&local, "both"), (&local, "layover")] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(name), "").unwrap();
        }
        let find = |name| find_program(name, bin.as_os_str(), &home);
        assert_eq!(find("layover"), local.join("layover"));
        assert_eq!(find("both"), bin.join("both"));
        assert_eq!(find("nowhere"), PathBuf::from("nowhere"));
        assert_eq!(find("/usr/bin/env"), PathBuf::from("/usr/bin/env"));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn tilde_round_trips() {
        let h = home();
        assert_eq!(tilde(&h.join("Sites/x")), "~/Sites/x");
        assert_eq!(expand("~/Sites/x"), h.join("Sites/x"));
        assert_eq!(tilde(Path::new("/usr/share")), "/usr/share");
    }
}
