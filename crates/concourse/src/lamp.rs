//! `concourse bar`: the waybar module. It follows the daemon and prints
//! one JSON line per change; with no daemon it says so, starts one, and
//! tries again.

use concourse_core::protocol::{Request, State};
use concourse_core::{bar, hypr, paths, time};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub fn run() -> i32 {
    let mut out = std::io::stdout().lock();
    let mut last = String::new();
    let mut started = false;
    let keys = launcher_keys();
    let keys = keys.as_deref();
    let mut emit = |line: String, last: &mut String| -> bool {
        if line != *last {
            if writeln!(out, "{line}").and_then(|_| out.flush()).is_err() {
                return false;
            }
            *last = line;
        }
        true
    };
    const BACKOFF_MS: [u64; 6] = [50, 100, 250, 500, 1000, 2000];
    let mut failures = 0usize;
    let mut line = String::new();
    let req_bytes = {
        let mut v = serde_json::to_vec(&Request::Subscribe).unwrap();
        v.push(b'\n');
        v
    };
    loop {
        match UnixStream::connect(paths::daemon_socket()) {
            Ok(mut s) => {
                started = false;
                if s.write_all(&req_bytes).is_ok() {
                    let mut reader = BufReader::with_capacity(1024, s);
                    let mut got_any = false;
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let Ok(state) = serde_json::from_str::<State>(line.trim()) else {
                                    continue;
                                };
                                got_any = true;
                                failures = 0;
                                if !emit(bar::line(Some(&state), time::now(), keys), &mut last) {
                                    // waybar went away.
                                    return 0;
                                }
                            }
                        }
                    }
                    if got_any {
                        failures = 1;
                    } else {
                        failures = failures.saturating_add(1);
                    }
                } else {
                    failures = failures.saturating_add(1);
                }
            }
            Err(_) => {
                failures = failures.saturating_add(1);
                if !started {
                    let _ = crate::daemon::spawn();
                    started = true;
                }
            }
        }
        if failures >= 2 && !emit(bar::line(None, time::now(), keys), &mut last) {
            return 0;
        }
        let delay = BACKOFF_MS[failures.saturating_sub(1).min(BACKOFF_MS.len() - 1)];
        std::thread::sleep(Duration::from_millis(delay));
    }
}

/// The keys the compositor opens the launcher with, or none when unsupported
/// or when no such plain bind exists.
fn launcher_keys() -> Option<String> {
    let list = bar_anchor::binds().ok()?;
    let mut lua = std::collections::BTreeMap::new();
    let raw: Vec<hypr::RawBind> = list
        .into_iter()
        .map(|b| {
            if let Some(expr) = b.lua_dispatch {
                lua.insert(b.description.clone(), expr);
            }
            hypr::RawBind {
                modmask: b.modmask,
                key: b.key,
                keycode: b.keycode,
                description: b.description,
                has_description: b.has_description,
                mouse: b.mouse,
                release: b.release,
                submap: b.submap,
            }
        })
        .collect();
    hypr::launcher_keys(&hypr::binds(&raw, &lua))
}
