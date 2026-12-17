//! Where Concourse keeps things. Each folder can be moved with an
//! environment variable, so a development build leaves the installed one
//! alone: `CONCOURSE_RUNTIME_DIR`, `CONCOURSE_STATE_DIR`,
//! `CONCOURSE_CACHE_DIR` and `CONCOURSE_CONFIG_DIR`.

use std::path::{Path, PathBuf};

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
    let home = home();
    match p.strip_prefix(&home) {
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

/// A sibling binary: next to this one when it is there (a ~/.local/bin or
/// target/ install), else by name on PATH.
pub fn sibling(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| {
            let p = exe.parent()?.join(name);
            p.exists().then_some(p)
        })
        .unwrap_or_else(|| PathBuf::from(name))
}

/// A program of another app (yard, waybill): on PATH, else in ~/.local/bin,
/// where the suite installs by hand.
pub fn program(name: &str) -> PathBuf {
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let p = dir.join(name);
            if p.is_file() {
                return p;
            }
        }
    }
    let local = home().join(".local/bin").join(name);
    if local.is_file() {
        return local;
    }
    PathBuf::from(name)
}

pub fn have_program(name: &str) -> bool {
    program(name).is_absolute()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_round_trips() {
        let h = home();
        assert_eq!(tilde(&h.join("Sites/x")), "~/Sites/x");
        assert_eq!(expand("~/Sites/x"), h.join("Sites/x"));
        assert_eq!(tilde(Path::new("/usr/share")), "/usr/share");
    }
}
