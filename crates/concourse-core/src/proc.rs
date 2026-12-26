//! Starting other programs: detached (their own session, no stdio), or to
//! read what they print, with a time limit.

use crate::paths;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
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
    match wait_with_timeout(&mut child, limit) {
        Ok(Some(status)) => {
            let s = reader.join().unwrap_or_default();
            let e = err_reader.join().unwrap_or_default();
            if status.success() {
                Ok(s)
            } else {
                Err(e.trim().to_string())
            }
        }
        Ok(None) => Err(format!("{prog} took longer than {} s", limit.as_secs())),
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(format!("{prog}: {e}"))
        }
    }
}

fn wait_with_timeout(child: &mut Child, limit: Duration) -> std::io::Result<Option<ExitStatus>> {
    #[cfg(target_os = "linux")]
    {
        struct Fd(libc::c_int);
        impl Drop for Fd {
            fn drop(&mut self) {
                // SAFETY: `self.0` is an owned file descriptor returned by pidfd_open.
                unsafe { libc::close(self.0) };
            }
        }
        // SAFETY: `child` has not been waited yet, so `child.id()` names a live or zombie child.
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0) };
        if raw >= 0 {
            let pidfd = Fd(raw as libc::c_int);
            let deadline = Instant::now() + limit;
            loop {
                let rem = deadline.saturating_duration_since(Instant::now());
                let mut timeout_ms = rem.as_millis().min(i32::MAX as u128) as libc::c_int;
                if timeout_ms == 0 && !rem.is_zero() {
                    timeout_ms = 1;
                }
                let mut pfd = libc::pollfd {
                    fd: pidfd.0,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: `pfd` is a valid stack pointer to one pollfd struct.
                let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
                if rc > 0 {
                    return child.wait().map(Some);
                }
                if rc == 0 {
                    // SAFETY: `pidfd` pins the exact child process, avoiding PID reuse races.
                    unsafe {
                        libc::syscall(
                            libc::SYS_pidfd_send_signal,
                            pidfd.0,
                            libc::SIGKILL,
                            std::ptr::null::<libc::c_void>(),
                            0,
                        );
                    }
                    let _ = child.wait();
                    return Ok(None);
                }
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
        }
    }
    let start = Instant::now();
    loop {
        match child.try_wait()? {
            Some(status) => return Ok(Some(status)),
            None if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(10)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
        }
    }
}
