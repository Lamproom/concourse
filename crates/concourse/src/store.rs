//! `concourse __store`: what `wl-paste --watch` runs for each copy. It
//! reads the copy from stdin and files it in clipboard history, unless the
//! app marked it sensitive or history is paused.

use concourse_core::clip::{Copied, Store};
use concourse_core::config::Config;
use concourse_core::{paths, time};
use std::io::Read;

/// Copies larger than this are not kept.
const MAX_BYTES: u64 = 32 * 1024 * 1024;

pub fn run() -> i32 {
    // wl-paste says what kind of copy this is: password managers mark
    // theirs sensitive, and a cleared clipboard is "nil" or "clear".
    if let Ok(s) = std::env::var("CLIPBOARD_STATE")
        && matches!(s.as_str(), "sensitive" | "nil" | "clear")
    {
        drain();
        return 0;
    }
    if paused() {
        drain();
        return 0;
    }
    let mut data = Vec::with_capacity(4096);
    {
        let stdin = std::io::stdin();
        let mut locked = stdin.lock();
        if locked
            .by_ref()
            .take(MAX_BYTES + 1)
            .read_to_end(&mut data)
            .is_err()
            || data.len() as u64 > MAX_BYTES
        {
            let _ = std::io::copy(&mut locked, &mut std::io::sink());
            return 0;
        }
    }
    if data.iter().all(u8::is_ascii_whitespace) {
        return 0;
    }
    let (cfg, _) = Config::load();
    if !cfg.clip.record {
        return 0;
    }
    let (max_items, secret_minutes) = (cfg.clip.max_items, cfg.clip.secret_minutes);
    let from = active_class();
    let store = Store::with(paths::clip_dir(), &cfg.clip);
    match store.add(
        Copied {
            data: &data,
            from: &from,
            at: time::now(),
        },
        max_items,
        secret_minutes,
    ) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("concourse: clipboard history: {e}");
            1
        }
    }
}

fn drain() {
    let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
}

fn paused() -> bool {
    let Ok(s) = std::fs::read_to_string(paths::pause_file()) else {
        return false;
    };
    match s.trim().parse::<f64>() {
        Ok(t) => t == 0.0 || t > time::now(),
        Err(_) => false,
    }
}

/// The class of the focused window: where the copy most likely came from.
pub(crate) fn active_class() -> String {
    bar_anchor::active_window()
        .ok()
        .flatten()
        .map(|w| w.app_id)
        .unwrap_or_default()
}
