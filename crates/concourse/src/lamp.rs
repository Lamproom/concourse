//! `concourse bar`: the waybar module. It follows the daemon and prints
//! one JSON line per change; with no daemon it says so, starts one, and
//! tries again.

use concourse_core::protocol::{Request, State};
use concourse_core::{bar, hypr, paths, proc, time};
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

/// The keys Hyprland opens the launcher with, or none when it has no such
/// bind (or the config builds it from variables).
fn launcher_keys() -> Option<String> {
    let json = proc::output(&["hyprctl", "binds", "-j"], Duration::from_secs(2)).ok()?;
    let raw: Vec<hypr::RawBind> = serde_json::from_str(&json).ok()?;
    let lua = hypr::read_lua_binds(&paths::expand("~/.config/hypr"));
    hypr::launcher_keys(&hypr::binds(&raw, &lua))
}
