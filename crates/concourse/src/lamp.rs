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
    loop {
        match UnixStream::connect(paths::daemon_socket()) {
            Ok(mut s) => {
                started = false;
                let req = serde_json::to_string(&Request::Subscribe).unwrap();
                if writeln!(s, "{req}").is_ok() {
                    // The daemon sends a line every change; the paused
                    // countdown needs a redraw now and then too, which the
                    // daemon's once-a-second check provides.
                    for line in BufReader::new(s).lines() {
                        let Ok(line) = line else { break };
                        let Ok(state) = serde_json::from_str::<State>(&line) else {
                            continue;
                        };
                        if !emit(bar::line(Some(&state), time::now(), keys), &mut last) {
                            // waybar went away.
                            return 0;
                        }
                    }
                }
            }
            Err(_) => {
                if !started {
                    let _ = crate::daemon::spawn();
                    started = true;
                }
            }
        }
        if !emit(bar::line(None, time::now(), keys), &mut last) {
            return 0;
        }
        std::thread::sleep(Duration::from_secs(2));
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
