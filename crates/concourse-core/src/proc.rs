//! Starting other programs: detached (their own session, no stdio), or to
//! read what they print, with a time limit.

use crate::paths;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `prog` ready to start, found where [`paths::program`] looks: a session's
/// PATH often has no ~/.local/bin.
pub fn command(prog: &str) -> Command {
    Command::new(paths::program(prog))
}

/// Starts `argv` in its own session with no stdio, so it outlives us.
pub fn detach(argv: &[String], dir: Option<&Path>) -> std::io::Result<()> {
    let (prog, rest) = argv
        .split_first()
        .ok_or_else(|| std::io::Error::other("nothing to run"))?;
    let mut c = command(prog);
    c.args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(d) = dir {
        c.current_dir(d);
    }
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    // Reap it from a thread so it never lingers as a zombie.
    let mut child = c.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Runs `argv` and returns its stdout, or an error with its stderr. Gives
/// up after `limit`.
pub fn output(argv: &[&str], limit: Duration) -> Result<String, String> {
    let (prog, rest) = argv.split_first().ok_or("nothing to run")?;
    let mut child = command(prog)
        .args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{prog}: {e}"))?;
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let s = reader.join().unwrap_or_default();
                let e = err_reader.join().unwrap_or_default();
                return if status.success() {
                    Ok(s)
                } else {
                    Err(e.trim().to_string())
                };
            }
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{prog} took longer than {} s", limit.as_secs()));
            }
        }
    }
}
