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
    let child = c.spawn()?;
    reap_later(child);
    Ok(())
}

#[cfg(target_os = "linux")]
struct Fd(libc::c_int);

#[cfg(target_os = "linux")]
impl Drop for Fd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            // SAFETY: `self.0` is an owned file descriptor.
            unsafe { libc::close(self.0) };
        }
    }
}

#[cfg(target_os = "linux")]
fn pidfd_open(pid: u32) -> Option<Fd> {
    // SAFETY: caller ensures `pid` has not been reaped yet.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
    (raw >= 0).then_some(Fd(raw as libc::c_int))
}

#[cfg(target_os = "linux")]
fn reap_later(mut child: Child) {
    use std::sync::{OnceLock, mpsc};
    struct ReaperHandle {
        tx: mpsc::Sender<(Child, Fd)>,
        eventfd: libc::c_int,
    }
    static REAPER: OnceLock<Option<ReaperHandle>> = OnceLock::new();
    let Some(pidfd) = pidfd_open(child.id()) else {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        return;
    };
    let handle = REAPER.get_or_init(|| {
        // SAFETY: creating an owned non-blocking cloexec eventfd.
        let efd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if efd < 0 {
            return None;
        }
        let (tx, rx) = mpsc::channel::<(Child, Fd)>();
        let started = std::thread::Builder::new()
            .name("concourse-reaper".into())
            .spawn(move || {
                let event = Fd(efd);
                let mut kids: Vec<(Child, Fd)> = Vec::new();
                let mut pfds: Vec<libc::pollfd> = Vec::new();
                loop {
                    pfds.clear();
                    pfds.push(libc::pollfd {
                        fd: event.0,
                        events: libc::POLLIN,
                        revents: 0,
                    });
                    for (_, pfd) in &kids {
                        pfds.push(libc::pollfd {
                            fd: pfd.0,
                            events: libc::POLLIN,
                            revents: 0,
                        });
                    }
                    // SAFETY: `pfds` is valid for `pfds.len()` entries.
                    let rc =
                        unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, -1) };
                    if rc < 0 {
                        if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                        {
                            continue;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    if pfds[0].revents != 0 {
                        let mut v = 0u64;
                        // SAFETY: reading 8 bytes into `v` from non-blocking eventfd.
                        unsafe {
                            libc::read(
                                event.0,
                                (&mut v as *mut u64).cast::<libc::c_void>(),
                                std::mem::size_of::<u64>(),
                            );
                        }
                        while let Ok(item) = rx.try_recv() {
                            kids.push(item);
                        }
                    }
                    let mut idx = kids.len();
                    while idx > 0 {
                        idx -= 1;
                        let revents = pfds.get(idx + 1).map_or(0, |p| p.revents);
                        if (revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP)) != 0 {
                            let (mut c, _fd) = kids.swap_remove(idx);
                            let _ = c.wait();
                        }
                    }
                }
            });
        if started.is_err() {
            // SAFETY: thread failed to start, so we own `efd`.
            unsafe { libc::close(efd) };
            return None;
        }
        Some(ReaperHandle { tx, eventfd: efd })
    });
    match handle {
        Some(h) => match h.tx.send((child, pidfd)) {
            Ok(()) => {
                let one = 1u64;
                // SAFETY: writing 8 bytes to non-blocking eventfd owned by the reaper thread.
                unsafe {
                    libc::write(
                        h.eventfd,
                        (&one as *const u64).cast::<libc::c_void>(),
                        std::mem::size_of::<u64>(),
                    );
                }
            }
            Err(mpsc::SendError((mut child, _))) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
        },
        None => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn reap_later(mut child: Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

/// Runs `argv` and returns its stdout, or an error with its stderr. Gives
/// up after `limit`.
pub fn output(argv: &[&str], limit: Duration) -> Result<String, String> {
    output_split(argv, limit).map(|(o, _)| o)
}

/// Runs `argv` and returns `(stdout, stderr)` on exit 0, or an error message
/// on non-zero exit or timeout.
pub fn output_split(argv: &[&str], limit: Duration) -> Result<(String, String), String> {
    let (status, out, err) = output_any(argv, limit)?;
    if status.success() {
        return Ok((out, err));
    }
    let said = if err.trim().is_empty() { out } else { err };
    Err(said.trim().to_string())
}

/// Runs `argv` and returns its exit status, stdout and stderr: for a tool
/// whose failure code is part of the answer it prints. An error only when it
/// did not start or took longer than `limit`.
pub fn output_any(argv: &[&str], limit: Duration) -> Result<(ExitStatus, String, String), String> {
    let (prog, rest) = argv.split_first().ok_or("nothing to run")?;
    let mut child = command(prog)
        .args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{prog}: {e}"))?;
    #[cfg(target_os = "linux")]
    if let Some(res) = output_linux_poll(prog, &mut child, limit) {
        return res;
    }
    output_threaded(prog, child, limit)
}

#[cfg(target_os = "linux")]
fn set_nonblock(fd: libc::c_int) {
    // SAFETY: valid owned fd.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
}

#[cfg(target_os = "linux")]
fn drain_nonblock(
    fd: libc::c_int,
    buf: &mut Vec<u8>,
    max_reads: usize,
    deadline: Option<Instant>,
) -> bool {
    let mut chunk = [0u8; 8192];
    let mut reads = 0usize;
    loop {
        if reads >= max_reads {
            return false;
        }
        if deadline.is_some_and(|dl| Instant::now() >= dl) {
            return true;
        }
        reads += 1;
        // SAFETY: reading into valid stack buffer from non-blocking pipe fd.
        let n = unsafe { libc::read(fd, chunk.as_mut_ptr().cast::<libc::c_void>(), chunk.len()) };
        if n > 0 {
            buf.extend_from_slice(&chunk[..n as usize]);
        } else if n == 0 {
            return true;
        } else {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                reads -= 1;
                continue;
            }
            return err.kind() != std::io::ErrorKind::WouldBlock;
        }
    }
}

#[cfg(target_os = "linux")]
fn output_linux_poll(
    prog: &str,
    child: &mut Child,
    limit: Duration,
) -> Option<Result<(ExitStatus, String, String), String>> {
    use std::os::fd::AsRawFd;
    let pidfd = pidfd_open(child.id())?;
    let out_pipe = child.stdout.take()?;
    let err_pipe = child.stderr.take()?;
    let out_fd = out_pipe.as_raw_fd();
    let err_fd = err_pipe.as_raw_fd();
    set_nonblock(out_fd);
    set_nonblock(err_fd);

    let mut out_buf = Vec::new();
    let mut err_buf = Vec::new();
    let mut out_done = false;
    let mut err_done = false;
    let deadline = Instant::now() + limit;

    let status = loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        let timeout_ms = if rem.is_zero() {
            0
        } else {
            (rem.as_millis().min(i32::MAX as u128) as libc::c_int).max(1)
        };
        let mut pfds = [libc::pollfd {
            fd: -1,
            events: 0,
            revents: 0,
        }; 3];
        let mut len = 0usize;
        let out_slot = if !out_done {
            pfds[len] = libc::pollfd {
                fd: out_fd,
                events: libc::POLLIN,
                revents: 0,
            };
            len += 1;
            Some(len - 1)
        } else {
            None
        };
        let err_slot = if !err_done {
            pfds[len] = libc::pollfd {
                fd: err_fd,
                events: libc::POLLIN,
                revents: 0,
            };
            len += 1;
            Some(len - 1)
        } else {
            None
        };
        let pid_slot = len;
        pfds[len] = libc::pollfd {
            fd: pidfd.0,
            events: libc::POLLIN,
            revents: 0,
        };
        len += 1;

        // SAFETY: `pfds` is valid for `len` entries.
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), len as libc::nfds_t, timeout_ms) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            let _ = child.kill();
            let _ = child.wait();
            return Some(Err(format!("{prog}: {err}")));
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
            return Some(Err(format!(
                "{prog} took longer than {} s",
                limit.as_secs()
            )));
        }
        if let Some(s) = out_slot
            && pfds[s].revents != 0
        {
            out_done = drain_nonblock(out_fd, &mut out_buf, 16, None);
        }
        if let Some(s) = err_slot
            && pfds[s].revents != 0
        {
            err_done = drain_nonblock(err_fd, &mut err_buf, 16, None);
        }
        if pfds[pid_slot].revents != 0 {
            if !out_done {
                let _ = drain_nonblock(out_fd, &mut out_buf, usize::MAX, Some(deadline));
            }
            if !err_done {
                let _ = drain_nonblock(err_fd, &mut err_buf, usize::MAX, Some(deadline));
            }
            break match child.wait() {
                Ok(st) => st,
                Err(e) => return Some(Err(format!("{prog}: {e}"))),
            };
        }
        if Instant::now() >= deadline {
            // SAFETY: `pidfd` pins the exact child process.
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
            return Some(Err(format!(
                "{prog} took longer than {} s",
                limit.as_secs()
            )));
        }
    };
    let out_s = String::from_utf8(out_buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    let err_s = String::from_utf8(err_buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    Some(Ok((status, out_s, err_s)))
}

fn output_threaded(
    prog: &str,
    mut child: Child,
    limit: Duration,
) -> Result<(ExitStatus, String, String), String> {
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    });
    let err_reader = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b);
        String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    });
    match wait_with_timeout(&mut child, limit) {
        Ok(Some(status)) => {
            let s = reader.join().unwrap_or_default();
            let e = err_reader.join().unwrap_or_default();
            Ok((status, s, e))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_drains_large_stdout_and_stderr_and_times_out() {
        let out = output(
            &[
                "sh",
                "-c",
                "head -c 200000 /dev/zero | tr '\\0' a; head -c 200000 /dev/zero | tr '\\0' b >&2",
            ],
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(out.len(), 200_000);
        let err = output(&["sleep", "5"], Duration::from_millis(150)).unwrap_err();
        assert!(err.contains("took longer"), "err={err}");
        let start = Instant::now();
        let flood = output(
            &[
                "sh",
                "-c",
                "while true; do printf 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\\n'; done",
            ],
            Duration::from_millis(120),
        )
        .unwrap_err();
        assert!(flood.contains("took longer"), "flood={flood}");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "flood took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn output_split_separates_stdout_and_stderr() {
        let (out, err) = output_split(
            &["sh", "-c", "printf out-data; printf err-warn >&2"],
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(out, "out-data");
        assert_eq!(err, "err-warn");
    }

    /// `yard summary` exits 1 while something is red, with its answer on
    /// stdout as always.
    #[test]
    fn a_failure_code_keeps_the_answer() {
        let argv = ["sh", "-c", "printf '{}'; exit 1"];
        let limit = Duration::from_secs(5);
        assert!(output_split(&argv, limit).is_err());
        let (status, out, _) = output_any(&argv, limit).unwrap();
        assert_eq!((status.code(), out.as_str()), (Some(1), "{}"));
    }
}
