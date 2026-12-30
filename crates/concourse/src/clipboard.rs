//! Native Wayland clipboard watcher and selection owner.
//!
//! Binds `ext_data_control_manager_v1` (with `zwlr_data_control_manager_v1`
//! fallback) and `wl_seat` on a single persistent daemon thread. Receives
//! copied payloads on bounded reader threads (32 MiB cap, 5 s without a byte) and
//! serves outgoing copies requested over `daemon.sock` on bounded writer
//! threads so a hung client never stalls the event loop.

use crate::daemon::Shared;
use concourse_core::clip::holds_secret;

#[cfg(target_os = "linux")]
pub(crate) const MAX_BYTES: usize = 32 * 1024 * 1024;
#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub(crate) const MAX_BYTES: usize = 32 * 1024 * 1024;

pub(crate) const PASSWORD_HINT_MIME: &str = "x-kde-passwordManagerHint";
pub(crate) const OWNED_MIME: &str = "application/x-concourse-owned";

const TEXT_PRIORITY: &[&str] = &["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];
const IMAGE_PRIORITY: &[&str] = &["image/png", "image/jpeg", "image/webp", "image/gif"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SelectionAction {
    Skip,
    Receive(Vec<String>),
    CheckHintThenReceive(Vec<String>),
}

pub(crate) fn select_text_mime(mimes: &[String]) -> Option<String> {
    if let Some(exact) = TEXT_PRIORITY
        .iter()
        .copied()
        .find(|&want| mimes.iter().any(|m| m == want))
    {
        return Some(exact.to_string());
    }
    mimes
        .iter()
        .find(|m| {
            m.starts_with("text/")
                && !m.starts_with("text/html")
                && !m.starts_with("text/rtf")
                && !m.starts_with("text/_moz_")
                && !m.starts_with("text/x-moz-")
        })
        .cloned()
}

pub(crate) fn select_image_mime(mimes: &[String]) -> Option<String> {
    if let Some(exact) = IMAGE_PRIORITY
        .iter()
        .copied()
        .find(|&want| mimes.iter().any(|m| m == want))
    {
        return Some(exact.to_string());
    }
    mimes.iter().find(|m| m.starts_with("image/")).cloned()
}

pub(crate) fn select_mimes(mimes: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(t) = select_text_mime(mimes) {
        out.push(t);
    }
    if let Some(i) = select_image_mime(mimes) {
        out.push(i);
    }
    out
}

pub(crate) fn decide_selection(mimes: &[String]) -> SelectionAction {
    if mimes.is_empty() || mimes.iter().any(|m| m == OWNED_MIME) {
        return SelectionAction::Skip;
    }
    let chosen = select_mimes(mimes);
    if chosen.is_empty() {
        return SelectionAction::Skip;
    }
    if mimes.iter().any(|m| m == PASSWORD_HINT_MIME) {
        SelectionAction::CheckHintThenReceive(chosen)
    } else {
        SelectionAction::Receive(chosen)
    }
}

/// Returns `true` when an `x-kde-passwordManagerHint` payload should be
/// treated as secret (fails closed on timeout, read error, empty, or unknown).
/// Only an explicit `"public"` value allows recording.
pub(crate) fn is_secret_hint(raw: Option<&[u8]>) -> bool {
    let Some(bytes) = raw else {
        return true;
    };
    let mut s = bytes;
    while let Some(&b) = s.first() {
        if b == 0 || b.is_ascii_whitespace() {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&b) = s.last() {
        if b == 0 || b.is_ascii_whitespace() {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    !s.eq_ignore_ascii_case(b"public")
}

pub(crate) fn copy_mimes(mime: Option<&str>) -> Vec<&str> {
    match mime.filter(|m| !m.is_empty()) {
        Some(m) => vec![m, OWNED_MIME],
        None => vec![
            "text/plain;charset=utf-8",
            "text/plain",
            "UTF8_STRING",
            OWNED_MIME,
        ],
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::{daemon, store};
    use concourse_core::clip::{Copied, SLOWEST_COPY, Store};
    use concourse_core::{paths, time};
    use std::io::ErrorKind;
    use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};
    use wayland_client::backend::{ObjectId, WaylandError};
    use wayland_client::protocol::{wl_callback, wl_registry, wl_seat};
    use wayland_client::{
        Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child,
    };
    use wayland_protocols::ext::data_control::v1::client::{
        ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
        ext_data_control_manager_v1::ExtDataControlManagerV1,
        ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
        ext_data_control_source_v1::{self, ExtDataControlSourceV1},
    };
    use wayland_protocols_wlr::data_control::v1::client::{
        zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
        zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
        zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
        zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
    };

    const MAX_READERS: usize = 8;
    const MAX_WRITERS: usize = 16;
    /// How long a transfer may stand still.
    const RECEIVE_TIMEOUT: Duration = Duration::from_secs(5);
    const HINT_TIMEOUT: Duration = Duration::from_millis(500);
    const HINT_MAX_BYTES: usize = 64;
    const SEND_TIMEOUT: Duration = Duration::from_secs(5);
    const INIT_TIMEOUT: Duration = Duration::from_secs(2);
    const COPY_REPLY_TIMEOUT: Duration = Duration::from_secs(2);

    struct EventFd(OwnedFd);

    impl EventFd {
        fn new() -> std::io::Result<Self> {
            // SAFETY: creating an owned non-blocking cloexec eventfd.
            let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: `fd` is a fresh unique fd returned by `eventfd`.
            Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) }))
        }

        fn signal(&self) {
            let one = 1u64;
            // SAFETY: writing 8 bytes to our non-blocking eventfd.
            unsafe {
                libc::write(
                    self.0.as_raw_fd(),
                    (&one as *const u64).cast::<libc::c_void>(),
                    std::mem::size_of::<u64>(),
                );
            }
        }

        fn drain(&self) {
            let mut val = 0u64;
            loop {
                // SAFETY: reading 8 bytes from our non-blocking eventfd.
                let n = unsafe {
                    libc::read(
                        self.0.as_raw_fd(),
                        (&mut val as *mut u64).cast::<libc::c_void>(),
                        std::mem::size_of::<u64>(),
                    )
                };
                if n <= 0 {
                    break;
                }
            }
        }

        fn as_raw_fd(&self) -> RawFd {
            self.0.as_raw_fd()
        }
    }

    struct CounterGuard(Arc<AtomicUsize>);

    impl Drop for CounterGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::AcqRel);
        }
    }

    fn try_acquire_slot(counter: &Arc<AtomicUsize>, limit: usize) -> Option<CounterGuard> {
        let mut cur = counter.load(Ordering::Acquire);
        loop {
            if cur >= limit {
                return None;
            }
            match counter.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(CounterGuard(counter.clone())),
                Err(next) => cur = next,
            }
        }
    }

    fn set_nonblock(fd: RawFd) -> bool {
        // SAFETY: `fd` is a valid owned descriptor.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags < 0 {
                return false;
            }
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == 0
        }
    }

    fn make_pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid 2-element output array for `pipe2`.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: both descriptors were freshly created by `pipe2`.
        let rfd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let wfd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        if !set_nonblock(rfd.as_raw_fd()) {
            return Err(std::io::Error::last_os_error());
        }
        Ok((rfd, wfd))
    }

    /// Reads to the end, giving up after `idle` without a byte or `total`
    /// altogether.
    fn read_fd_limited(
        fd: OwnedFd,
        max_bytes: usize,
        idle: Duration,
        total: Duration,
    ) -> Option<Vec<u8>> {
        let last = Instant::now() + total;
        let mut deadline = last.min(Instant::now() + idle);
        let raw = fd.as_raw_fd();
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return None;
            }
            let wait_ms = rem.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
            let mut pfd = libc::pollfd {
                fd: raw,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to one valid `pollfd`.
            let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
            if rc < 0 {
                if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                    continue;
                }
                return None;
            }
            if rc == 0 {
                return None;
            }
            if (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                loop {
                    let take = buf
                        .len()
                        .min(max_bytes.saturating_add(1).saturating_sub(out.len()));
                    if take == 0 {
                        return None;
                    }
                    // SAFETY: `buf[..take]` is valid writable memory.
                    let n = unsafe { libc::read(raw, buf.as_mut_ptr().cast(), take) };
                    if n > 0 {
                        let got = n as usize;
                        if out.len().saturating_add(got) > max_bytes {
                            return None;
                        }
                        out.extend_from_slice(&buf[..got]);
                        deadline = last.min(Instant::now() + idle);
                    } else if n == 0 {
                        return Some(out);
                    } else {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == ErrorKind::Interrupted {
                            continue;
                        }
                        if err.kind() == ErrorKind::WouldBlock {
                            break;
                        }
                        return None;
                    }
                }
                if (pfd.revents & libc::POLLERR) != 0 {
                    return None;
                }
            }
        }
    }

    /// Writes all of `data`, giving up after `idle` in which nothing was read:
    /// a slow reader still gets everything.
    fn write_fd_timeout(fd: OwnedFd, data: &[u8], idle: Duration) {
        let raw = fd.as_raw_fd();
        if !set_nonblock(raw) {
            return;
        }
        let mut deadline = Instant::now() + idle;
        let mut off = 0usize;
        while off < data.len() {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return;
            }
            let wait_ms = rem.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
            let mut pfd = libc::pollfd {
                fd: raw,
                events: libc::POLLOUT,
                revents: 0,
            };
            // SAFETY: `pfd` points to one valid `pollfd`.
            let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
            if rc < 0 {
                if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                    continue;
                }
                return;
            }
            if rc == 0 || (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                return;
            }
            if (pfd.revents & libc::POLLOUT) != 0 {
                loop {
                    let rem_slice = &data[off..];
                    // SAFETY: writing from valid immutable slice; handle EPIPE cleanly.
                    let n = unsafe { libc::write(raw, rem_slice.as_ptr().cast(), rem_slice.len()) };
                    if n > 0 {
                        off += n as usize;
                        if off >= data.len() {
                            return;
                        }
                        deadline = Instant::now() + idle;
                    } else if n == 0 {
                        return;
                    } else {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == ErrorKind::Interrupted {
                            continue;
                        }
                        if err.kind() == ErrorKind::WouldBlock {
                            break;
                        }
                        // EPIPE or other write failure: reader went away.
                        return;
                    }
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const IDLE: Duration = Duration::from_millis(150);

        /// Longer in all than [`IDLE`], and never still for that long.
        #[test]
        fn a_slow_reader_gets_everything() {
            use std::io::Read;
            let (rfd, wfd) = make_pipe().unwrap();
            let data = vec![7u8; 640 * 1024];
            let len = data.len();
            let writer = std::thread::spawn(move || write_fd_timeout(wfd, &data, IDLE));
            let mut r = std::fs::File::from(rfd);
            let (mut got, mut buf) = (0, vec![0u8; 64 * 1024]);
            loop {
                std::thread::sleep(Duration::from_millis(30));
                match r.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => got += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(e) => panic!("{e}"),
                }
            }
            writer.join().unwrap();
            assert_eq!(got, len);
        }

        #[test]
        fn a_slow_source_is_read_to_its_end_but_not_for_ever() {
            use std::io::Write;
            let slow = |total| {
                let (rfd, wfd) = make_pipe().unwrap();
                let writer = std::thread::spawn(move || {
                    let mut w = std::fs::File::from(wfd);
                    for _ in 0..10 {
                        std::thread::sleep(Duration::from_millis(30));
                        if w.write_all(b"x").is_err() {
                            break;
                        }
                    }
                });
                let got = read_fd_limited(rfd, 1024, IDLE, total);
                writer.join().unwrap();
                got
            };
            assert_eq!(slow(Duration::from_secs(10)).unwrap().len(), 10);
            assert!(slow(Duration::from_millis(200)).is_none());
        }
    }

    /// Connects to Wayland using the environment first, falling back to the
    /// first `wayland-*` socket in `$XDG_RUNTIME_DIR` without mutating env.
    pub(crate) fn connect_wayland() -> Result<Connection, String> {
        if let Ok(conn) = Connection::connect_to_env() {
            return Ok(conn);
        }
        let rt = std::env::var_os("XDG_RUNTIME_DIR")
            .ok_or_else(|| "Wayland unavailable (XDG_RUNTIME_DIR unset)".to_string())?;
        let rt = std::path::PathBuf::from(rt);
        let Ok(rd) = std::fs::read_dir(&rt) else {
            return Err("Wayland unavailable (cannot read XDG_RUNTIME_DIR)".into());
        };
        let mut socks: Vec<std::path::PathBuf> = rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name();
                let s = name.to_string_lossy();
                (s.starts_with("wayland-") && !s.ends_with(".lock")).then_some(e.path())
            })
            .collect();
        socks.sort();
        for sock in socks {
            if let Ok(stream) = UnixStream::connect(&sock)
                && let Ok(conn) = Connection::from_socket(stream)
            {
                return Ok(conn);
            }
        }
        Err("Wayland compositor socket not found".into())
    }

    /// Performs a Wayland display roundtrip bounded by `timeout`.
    pub(crate) fn roundtrip_timeout<S>(
        conn: &Connection,
        queue: &mut EventQueue<S>,
        state: &mut S,
        is_done: impl Fn(&S) -> bool,
        reset_done: impl FnOnce(&mut S),
        timeout: Duration,
    ) -> Result<(), String>
    where
        S: Dispatch<wl_callback::WlCallback, ()> + 'static,
    {
        reset_done(state);
        let qh = queue.handle();
        let _cb = conn.display().sync(&qh, ());
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(err) = conn.protocol_error() {
                return Err(format!("Wayland protocol error: {err}"));
            }
            if is_done(state) {
                return Ok(());
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err("Wayland roundtrip timed out".into());
            }
            if let Err(e) = conn.flush() {
                match e {
                    WaylandError::Io(io) if io.kind() == ErrorKind::WouldBlock => {}
                    other => return Err(format!("Wayland flush failed: {other}")),
                }
            }
            queue
                .dispatch_pending(state)
                .map_err(|e| format!("Wayland dispatch failed: {e}"))?;
            if is_done(state) {
                return Ok(());
            }
            let Some(guard) = queue.prepare_read() else {
                continue;
            };
            let wait_ms = rem.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to one valid `pollfd`.
            let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                drop(guard);
                if err.kind() == ErrorKind::Interrupted {
                    continue;
                }
                return Err(format!("Wayland poll failed: {err}"));
            }
            if rc == 0 {
                drop(guard);
                return Err("Wayland roundtrip timed out".into());
            }
            if let Err(e) = guard.read() {
                match e {
                    WaylandError::Io(io) if io.kind() == ErrorKind::WouldBlock => {}
                    other => return Err(format!("Wayland read failed: {other}")),
                }
            }
            queue
                .dispatch_pending(state)
                .map_err(|e| format!("Wayland dispatch failed: {e}"))?;
        }
    }

    struct ProbeState {
        has_ext: bool,
        has_wlr: bool,
        has_seat: bool,
        sync_done: bool,
    }

    impl Dispatch<wl_registry::WlRegistry, ()> for ProbeState {
        fn event(
            state: &mut Self,
            _: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global { interface, .. } = event {
                match interface.as_str() {
                    "ext_data_control_manager_v1" => state.has_ext = true,
                    "zwlr_data_control_manager_v1" => state.has_wlr = true,
                    "wl_seat" => state.has_seat = true,
                    _ => {}
                }
            }
        }
    }

    impl Dispatch<wl_callback::WlCallback, ()> for ProbeState {
        fn event(
            state: &mut Self,
            _: &wl_callback::WlCallback,
            event: wl_callback::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if matches!(event, wl_callback::Event::Done { .. }) {
                state.sync_done = true;
            }
        }
    }

    /// Probes which Wayland data-control protocol the compositor advertises.
    pub fn probe_data_control() -> Result<Option<&'static str>, String> {
        let conn = connect_wayland()?;
        let mut queue = conn.new_event_queue::<ProbeState>();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut state = ProbeState {
            has_ext: false,
            has_wlr: false,
            has_seat: false,
            sync_done: false,
        };
        roundtrip_timeout(
            &conn,
            &mut queue,
            &mut state,
            |s| s.sync_done,
            |s| s.sync_done = false,
            INIT_TIMEOUT,
        )?;
        if !state.has_seat {
            return Ok(None);
        }
        if state.has_ext {
            Ok(Some("ext-data-control-v1"))
        } else if state.has_wlr {
            Ok(Some("zwlr-data-control-v1"))
        } else {
            Ok(None)
        }
    }

    enum ClipCmd {
        Copy {
            data: Vec<u8>,
            mime: Option<String>,
            reply: mpsc::Sender<Result<(), String>>,
        },
        ReceiveAfterHint {
            offer_gen: u64,
            mimes: Vec<String>,
            /// When it was copied.
            at: f64,
        },
    }

    fn owned_clip_path() -> std::path::PathBuf {
        paths::runtime_dir().join("owned-clip.bin")
    }

    fn save_owned_clip(mime: Option<&str>, data: &[u8]) {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;

        if holds_secret(data) {
            clear_owned_clip();
            return;
        }
        let mime_bytes = mime.unwrap_or("").as_bytes();
        if mime_bytes.len() > 4096 || data.len() > MAX_BYTES {
            clear_owned_clip();
            return;
        }
        let dir = paths::runtime_dir();
        if std::fs::create_dir_all(&dir).is_err() {
            clear_owned_clip();
            return;
        }
        let dst = owned_clip_path();
        let tmp = dir.join(format!("owned-clip-{}.tmp", std::process::id()));
        let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)
        else {
            clear_owned_clip();
            return;
        };
        let len_le = (mime_bytes.len() as u32).to_le_bytes();
        let ok = f.write_all(&len_le).is_ok()
            && f.write_all(mime_bytes).is_ok()
            && f.write_all(data).is_ok()
            && f.sync_all().is_ok();
        drop(f);
        if ok && std::fs::rename(&tmp, &dst).is_ok() {
            return;
        }
        let _ = std::fs::remove_file(&tmp);
        clear_owned_clip();
    }

    fn clear_owned_clip() {
        let _ = std::fs::remove_file(owned_clip_path());
    }

    fn load_owned_clip() -> Option<(Vec<u8>, Option<String>)> {
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;

        let path = owned_clip_path();
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .ok()?;
        let meta = f.metadata().ok()?;
        if !meta.file_type().is_file() || meta.len() > (MAX_BYTES as u64 + 4100) {
            return None;
        }
        let mut raw = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
        f.take(MAX_BYTES as u64 + 4101).read_to_end(&mut raw).ok()?;
        if raw.len() < 4 || raw.len() > MAX_BYTES + 4100 {
            return None;
        }
        let mime_len = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
        if mime_len > 4096 || 4 + mime_len > raw.len() {
            return None;
        }
        let mime_str = std::str::from_utf8(&raw[4..4 + mime_len]).ok()?;
        let mime = (!mime_str.is_empty()).then(|| mime_str.to_string());
        let data = raw[4 + mime_len..].to_vec();
        (!data.is_empty()).then_some((data, mime))
    }

    fn record_clip_bytes(d: &Shared, data: &[u8], from: &str, at: f64) {
        if recording(d) {
            store_clip_bytes(d, data, from, at);
        }
    }

    fn recording(d: &Shared) -> bool {
        daemon::config(d).clip.record && !daemon::is_paused(d)
    }

    fn store_clip_bytes(d: &Shared, data: &[u8], from: &str, at: f64) {
        if data.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        let clip_cfg = &daemon::config(d).clip;
        let s = Store::with(paths::clip_dir(), clip_cfg);
        match s.add(
            Copied { data, from, at },
            clip_cfg.max_items,
            clip_cfg.secret_minutes,
        ) {
            Ok(Some(_)) => {
                daemon::set_store_problem(d, None);
                daemon::refresh_clips(d, &s);
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("concourse: clipboard history: {e}");
                daemon::set_store_problem(d, Some(format!("the last copy was not stored: {e}")));
            }
        }
    }

    #[derive(Clone)]
    pub struct ClipboardHandle {
        tx: mpsc::Sender<ClipCmd>,
        wake: Arc<EventFd>,
    }

    impl ClipboardHandle {
        pub fn copy(&self, data: Vec<u8>, mime: Option<String>) -> Result<(), String> {
            let (reply_tx, reply_rx) = mpsc::channel();
            self.tx
                .send(ClipCmd::Copy {
                    data,
                    mime,
                    reply: reply_tx,
                })
                .map_err(|_| "clipboard watcher thread stopped".to_string())?;
            self.wake.signal();
            reply_rx
                .recv_timeout(COPY_REPLY_TIMEOUT)
                .map_err(|_| "clipboard copy timed out".to_string())?
        }
    }

    pub fn spawn(d: Shared) -> ClipboardHandle {
        let (tx, rx) = mpsc::channel();
        let wake = match EventFd::new() {
            Ok(e) => Arc::new(e),
            Err(e) => {
                eprintln!("concourse: eventfd (clipboard): {e}");
                daemon::set_watcher(&d, Some(format!("clipboard eventfd: {e}")));
                // Return a dummy disconnected handle; caller errors cleanly on copy.
                let (dead_tx, _dead_rx) = mpsc::channel();
                // SAFETY: fall back only if kernel eventfd creation failed; never polled.
                let dummy = EventFd(unsafe { OwnedFd::from_raw_fd(libc::dup(0)) });
                return ClipboardHandle {
                    tx: dead_tx,
                    wake: Arc::new(dummy),
                };
            }
        };
        let wake_bg = wake.clone();
        std::thread::Builder::new()
            .name("concourse-clip".into())
            .spawn(move || run_watcher(d, rx, wake_bg))
            .expect("spawn concourse-clip thread");
        ClipboardHandle { tx, wake }
    }

    #[derive(Default)]
    struct OfferData(Mutex<Vec<String>>);

    struct SourceData {
        /// Taken out once another app owns the clipboard: the object itself
        /// can outlive its use.
        payload: Mutex<Option<Arc<Vec<u8>>>>,
        active_writers: Arc<AtomicUsize>,
    }

    enum Manager {
        Ext(ExtDataControlManagerV1),
        Wlr(ZwlrDataControlManagerV1),
    }

    enum Device {
        Ext(ExtDataControlDeviceV1),
        Wlr(ZwlrDataControlDeviceV1),
    }

    enum CurrentOffer {
        Ext(ExtDataControlOfferV1),
        Wlr(ZwlrDataControlOfferV1),
    }

    impl CurrentOffer {
        fn destroy(&self) {
            match self {
                CurrentOffer::Ext(o) => o.destroy(),
                CurrentOffer::Wlr(o) => o.destroy(),
            }
        }

        fn receive(&self, mime: String, fd: OwnedFd) {
            match self {
                CurrentOffer::Ext(o) => o.receive(mime, fd.as_fd()),
                CurrentOffer::Wlr(o) => o.receive(mime, fd.as_fd()),
            }
        }

        fn mimes(&self) -> Vec<String> {
            match self {
                CurrentOffer::Ext(o) => o
                    .data::<OfferData>()
                    .map(|d| d.0.lock().unwrap().clone())
                    .unwrap_or_default(),
                CurrentOffer::Wlr(o) => o
                    .data::<OfferData>()
                    .map(|d| d.0.lock().unwrap().clone())
                    .unwrap_or_default(),
            }
        }
    }

    enum OwnedSource {
        Ext(ExtDataControlSourceV1),
        Wlr(ZwlrDataControlSourceV1),
    }

    impl OwnedSource {
        fn id(&self) -> ObjectId {
            match self {
                OwnedSource::Ext(s) => s.id(),
                OwnedSource::Wlr(s) => s.id(),
            }
        }
    }

    struct ClipState {
        d: Shared,
        seat: Option<wl_seat::WlSeat>,
        ext_mgr: Option<ExtDataControlManagerV1>,
        wlr_mgr: Option<ZwlrDataControlManagerV1>,
        sync_done: bool,
        finished: bool,
        current_offer: Option<CurrentOffer>,
        offer_gen: u64,
        owned_source: Option<OwnedSource>,
        active_readers: Arc<AtomicUsize>,
        active_writers: Arc<AtomicUsize>,
        cmd_tx: mpsc::Sender<ClipCmd>,
        wake: Arc<EventFd>,
        skip_initial_selection: bool,
    }

    impl ClipState {
        fn handle_selection(&mut self, offer: Option<CurrentOffer>, conn: &Connection) {
            if let Some(prev) = self.current_offer.take() {
                prev.destroy();
            }
            self.offer_gen = self.offer_gen.wrapping_add(1);
            let offer_gen = self.offer_gen;
            let Some(offer) = offer else {
                clear_owned_clip();
                return;
            };
            self.current_offer = Some(offer);
            let mimes = self
                .current_offer
                .as_ref()
                .map(CurrentOffer::mimes)
                .unwrap_or_default();
            if !mimes.iter().any(|m| m == OWNED_MIME) {
                clear_owned_clip();
            }
            if !daemon::config(&self.d).clip.record || daemon::is_paused(&self.d) {
                return;
            }
            let at = time::now();
            match decide_selection(&mimes) {
                SelectionAction::Skip => {}
                SelectionAction::CheckHintThenReceive(chosen) => {
                    let Some(guard) = try_acquire_slot(&self.active_readers, MAX_READERS) else {
                        return;
                    };
                    let Ok((rfd, wfd)) = make_pipe() else {
                        return;
                    };
                    if let Some(cur) = self.current_offer.as_ref() {
                        cur.receive(PASSWORD_HINT_MIME.to_string(), wfd);
                    } else {
                        return;
                    }
                    let _ = conn.flush();
                    let tx = self.cmd_tx.clone();
                    let wake = self.wake.clone();
                    std::thread::spawn(move || {
                        let _guard = guard;
                        let hint = read_fd_limited(rfd, HINT_MAX_BYTES, HINT_TIMEOUT, HINT_TIMEOUT);
                        if !is_secret_hint(hint.as_deref()) {
                            let _ = tx.send(ClipCmd::ReceiveAfterHint {
                                offer_gen,
                                mimes: chosen,
                                at,
                            });
                            wake.signal();
                        }
                    });
                }
                SelectionAction::Receive(chosen) => {
                    for mime in chosen {
                        self.start_receive_payload(mime, at, conn);
                    }
                }
            }
        }

        fn start_receive_payload(&self, mime: String, at: f64, conn: &Connection) {
            if !daemon::config(&self.d).clip.record || daemon::is_paused(&self.d) {
                return;
            }
            let Some(cur) = self.current_offer.as_ref() else {
                return;
            };
            let Some(guard) = try_acquire_slot(&self.active_readers, MAX_READERS) else {
                return;
            };
            let Ok((rfd, wfd)) = make_pipe() else {
                return;
            };
            cur.receive(mime, wfd);
            let _ = conn.flush();
            let d = self.d.clone();
            std::thread::spawn(move || {
                let _guard = guard;
                let from = store::active_class();
                let total = Duration::from_secs(SLOWEST_COPY);
                let Some(data) = read_fd_limited(rfd, MAX_BYTES, RECEIVE_TIMEOUT, total) else {
                    return;
                };
                record_clip_bytes(&d, &data, &from, at);
            });
        }
    }

    impl Dispatch<wl_registry::WlRegistry, ()> for ClipState {
        fn event(
            state: &mut Self,
            registry: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
            {
                match interface.as_str() {
                    "wl_seat" if state.seat.is_none() => {
                        state.seat = Some(registry.bind::<wl_seat::WlSeat, _, _>(name, 1, qh, ()));
                    }
                    "ext_data_control_manager_v1" if state.ext_mgr.is_none() => {
                        state.ext_mgr =
                            Some(registry.bind::<ExtDataControlManagerV1, _, _>(name, 1, qh, ()));
                    }
                    "zwlr_data_control_manager_v1" if state.wlr_mgr.is_none() => {
                        state.wlr_mgr = Some(registry.bind::<ZwlrDataControlManagerV1, _, _>(
                            name,
                            version.min(2),
                            qh,
                            (),
                        ));
                    }
                    _ => {}
                }
            }
        }
    }

    impl Dispatch<wl_callback::WlCallback, ()> for ClipState {
        fn event(
            state: &mut Self,
            _: &wl_callback::WlCallback,
            event: wl_callback::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if matches!(event, wl_callback::Event::Done { .. }) {
                state.sync_done = true;
            }
        }
    }

    delegate_noop!(ClipState: ignore wl_seat::WlSeat);
    delegate_noop!(ClipState: ignore ExtDataControlManagerV1);
    delegate_noop!(ClipState: ignore ZwlrDataControlManagerV1);

    impl Dispatch<ExtDataControlOfferV1, OfferData> for ClipState {
        fn event(
            _: &mut Self,
            _: &ExtDataControlOfferV1,
            event: ext_data_control_offer_v1::Event,
            data: &OfferData,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
                data.0.lock().unwrap().push(mime_type);
            }
        }
    }

    impl Dispatch<ZwlrDataControlOfferV1, OfferData> for ClipState {
        fn event(
            _: &mut Self,
            _: &ZwlrDataControlOfferV1,
            event: zwlr_data_control_offer_v1::Event,
            data: &OfferData,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let zwlr_data_control_offer_v1::Event::Offer { mime_type } = event {
                data.0.lock().unwrap().push(mime_type);
            }
        }
    }

    impl Dispatch<ExtDataControlDeviceV1, ()> for ClipState {
        fn event(
            state: &mut Self,
            proxy: &ExtDataControlDeviceV1,
            event: ext_data_control_device_v1::Event,
            _: &(),
            conn: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                ext_data_control_device_v1::Event::DataOffer { .. } => {}
                ext_data_control_device_v1::Event::Selection { id } => {
                    if state.skip_initial_selection {
                        state.skip_initial_selection = false;
                        if let Some(prev) = state.current_offer.take() {
                            prev.destroy();
                        }
                        if let Some(offer) = id {
                            let cur = CurrentOffer::Ext(offer);
                            if !cur.mimes().iter().any(|m| m == OWNED_MIME) {
                                clear_owned_clip();
                            }
                            state.current_offer = Some(cur);
                        }
                        return;
                    }
                    state.handle_selection(id.map(CurrentOffer::Ext), conn);
                }
                ext_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                    offer.destroy();
                }
                ext_data_control_device_v1::Event::Finished => {
                    proxy.destroy();
                    state.finished = true;
                }
                _ => {}
            }
        }

        event_created_child!(ClipState, ExtDataControlDeviceV1, [
            ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, OfferData::default()),
        ]);
    }

    impl Dispatch<ZwlrDataControlDeviceV1, ()> for ClipState {
        fn event(
            state: &mut Self,
            proxy: &ZwlrDataControlDeviceV1,
            event: zwlr_data_control_device_v1::Event,
            _: &(),
            conn: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                zwlr_data_control_device_v1::Event::DataOffer { .. } => {}
                zwlr_data_control_device_v1::Event::Selection { id } => {
                    if state.skip_initial_selection {
                        state.skip_initial_selection = false;
                        if let Some(prev) = state.current_offer.take() {
                            prev.destroy();
                        }
                        if let Some(offer) = id {
                            let cur = CurrentOffer::Wlr(offer);
                            if !cur.mimes().iter().any(|m| m == OWNED_MIME) {
                                clear_owned_clip();
                            }
                            state.current_offer = Some(cur);
                        }
                        return;
                    }
                    state.handle_selection(id.map(CurrentOffer::Wlr), conn);
                }
                zwlr_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                    offer.destroy();
                }
                zwlr_data_control_device_v1::Event::Finished => {
                    proxy.destroy();
                    state.finished = true;
                }
                _ => {}
            }
        }

        event_created_child!(ClipState, ZwlrDataControlDeviceV1, [
            zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, OfferData::default()),
        ]);
    }

    fn spawn_source_sender(mime_type: &str, fd: OwnedFd, data: &SourceData) {
        if mime_type == OWNED_MIME {
            return;
        }
        let Some(guard) = try_acquire_slot(&data.active_writers, MAX_WRITERS) else {
            return;
        };
        let Some(payload) = data.payload.lock().unwrap().clone() else {
            return;
        };
        std::thread::spawn(move || {
            let _guard = guard;
            write_fd_timeout(fd, &payload, SEND_TIMEOUT);
        });
    }

    impl Dispatch<ExtDataControlSourceV1, SourceData> for ClipState {
        fn event(
            state: &mut Self,
            proxy: &ExtDataControlSourceV1,
            event: ext_data_control_source_v1::Event,
            data: &SourceData,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                    spawn_source_sender(&mime_type, fd, data);
                }
                ext_data_control_source_v1::Event::Cancelled => {
                    data.payload.lock().unwrap().take();
                    if state
                        .owned_source
                        .as_ref()
                        .is_some_and(|s| s.id() == proxy.id())
                    {
                        state.owned_source = None;
                    }
                    proxy.destroy();
                }
                _ => {}
            }
        }
    }

    impl Dispatch<ZwlrDataControlSourceV1, SourceData> for ClipState {
        fn event(
            state: &mut Self,
            proxy: &ZwlrDataControlSourceV1,
            event: zwlr_data_control_source_v1::Event,
            data: &SourceData,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                zwlr_data_control_source_v1::Event::Send { mime_type, fd } => {
                    spawn_source_sender(&mime_type, fd, data);
                }
                zwlr_data_control_source_v1::Event::Cancelled => {
                    data.payload.lock().unwrap().take();
                    if state
                        .owned_source
                        .as_ref()
                        .is_some_and(|s| s.id() == proxy.id())
                    {
                        state.owned_source = None;
                    }
                    proxy.destroy();
                }
                _ => {}
            }
        }
    }

    fn set_selection_cmd(
        mgr: &Manager,
        dev: &Device,
        state: &mut ClipState,
        qh: &QueueHandle<ClipState>,
        conn: &Connection,
        data: Arc<Vec<u8>>,
        mime: Option<String>,
    ) -> Result<(), String> {
        let sdata = SourceData {
            payload: Mutex::new(Some(data)),
            active_writers: state.active_writers.clone(),
        };
        let offered = copy_mimes(mime.as_deref());
        let src = match (mgr, dev) {
            (Manager::Ext(m), Device::Ext(d)) => {
                let s = m.create_data_source(qh, sdata);
                for mt in offered {
                    s.offer(mt.to_string());
                }
                d.set_selection(Some(&s));
                OwnedSource::Ext(s)
            }
            (Manager::Wlr(m), Device::Wlr(d)) => {
                let s = m.create_data_source(qh, sdata);
                for mt in offered {
                    s.offer(mt.to_string());
                }
                d.set_selection(Some(&s));
                OwnedSource::Wlr(s)
            }
            _ => return Err("clipboard manager/device mismatch".into()),
        };
        // Keep the previous source alive until the compositor sends `cancelled`.
        state.owned_source = Some(src);
        if let Err(e) = conn.flush() {
            match e {
                WaylandError::Io(io) if io.kind() == ErrorKind::WouldBlock => {}
                other => return Err(format!("Wayland flush failed: {other}")),
            }
        }
        Ok(())
    }

    fn drain_disconnected_cmds(rx: &mpsc::Receiver<ClipCmd>) -> bool {
        loop {
            match rx.try_recv() {
                Ok(ClipCmd::Copy { reply, .. }) => {
                    let _ = reply.send(Err("clipboard watcher disconnected from Wayland".into()));
                }
                Ok(ClipCmd::ReceiveAfterHint { .. }) => {}
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(mpsc::TryRecvError::Disconnected) => return false,
            }
        }
    }

    fn wait_backoff(rx: &mpsc::Receiver<ClipCmd>, wake: &EventFd, total: Duration) -> bool {
        let deadline = Instant::now() + total;
        loop {
            if !drain_disconnected_cmds(rx) {
                return false;
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return true;
            }
            let wait_ms = rem.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
            let mut pfd = libc::pollfd {
                fd: wake.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to one valid `pollfd`.
            let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
            if rc > 0 {
                wake.drain();
            }
        }
    }

    fn run_session(
        d: &Shared,
        rx: &mpsc::Receiver<ClipCmd>,
        wake: &Arc<EventFd>,
        active_readers: &Arc<AtomicUsize>,
        active_writers: &Arc<AtomicUsize>,
        last_problem: &mut Option<String>,
    ) -> Result<(), String> {
        let (hint_tx, hint_rx) = mpsc::channel();
        let conn = connect_wayland()?;
        let mut queue = conn.new_event_queue::<ClipState>();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut state = ClipState {
            d: d.clone(),
            seat: None,
            ext_mgr: None,
            wlr_mgr: None,
            sync_done: false,
            finished: false,
            current_offer: None,
            offer_gen: 0,
            owned_source: None,
            active_readers: active_readers.clone(),
            active_writers: active_writers.clone(),
            cmd_tx: hint_tx,
            wake: wake.clone(),
            skip_initial_selection: true,
        };
        roundtrip_timeout(
            &conn,
            &mut queue,
            &mut state,
            |s| s.sync_done,
            |s| s.sync_done = false,
            INIT_TIMEOUT,
        )?;
        let seat = state
            .seat
            .clone()
            .ok_or_else(|| "Wayland compositor has no wl_seat".to_string())?;
        let (mgr, dev) = if let Some(ext) = state.ext_mgr.clone() {
            let dev = ext.get_data_device(&seat, &qh, ());
            (Manager::Ext(ext), Device::Ext(dev))
        } else if let Some(wlr) = state.wlr_mgr.clone() {
            let dev = wlr.get_data_device(&seat, &qh, ());
            (Manager::Wlr(wlr), Device::Wlr(dev))
        } else {
            return Err(
                "Wayland compositor lacks ext-data-control-v1 and zwlr-data-control-v1".into(),
            );
        };
        // Complete the initial selection delivery before marking the watcher healthy.
        roundtrip_timeout(
            &conn,
            &mut queue,
            &mut state,
            |s| s.sync_done,
            |s| s.sync_done = false,
            INIT_TIMEOUT,
        )?;
        state.skip_initial_selection = false;
        if state.current_offer.is_none()
            && let Some((data, mime)) = load_owned_clip()
        {
            let _ = set_selection_cmd(&mgr, &dev, &mut state, &qh, &conn, Arc::new(data), mime);
        }
        *last_problem = None;
        daemon::set_watcher(d, None);

        while !state.finished {
            if let Some(err) = conn.protocol_error() {
                return Err(format!("Wayland protocol error: {err}"));
            }
            while let Ok(cmd) = hint_rx.try_recv() {
                if let ClipCmd::ReceiveAfterHint {
                    offer_gen,
                    mimes,
                    at,
                } = cmd
                    && state.offer_gen == offer_gen
                    && state.current_offer.is_some()
                {
                    for mime in mimes {
                        state.start_receive_payload(mime, at, &conn);
                    }
                }
            }
            loop {
                match rx.try_recv() {
                    Ok(ClipCmd::Copy { data, mime, reply }) => {
                        let data = Arc::new(data);
                        let persisted = data.clone();
                        let persisted_mime = mime.clone();
                        let res = set_selection_cmd(&mgr, &dev, &mut state, &qh, &conn, data, mime);
                        if res.is_err() {
                            let _ = reply.send(res);
                            return Err("clipboard selection update failed".into());
                        }
                        // Decided before the answer: a pause that follows it
                        // is about the next copy.
                        let storing = recording(d).then(daemon::Storing::start);
                        let at = time::now();
                        let _ = reply.send(Ok(()));
                        save_owned_clip(persisted_mime.as_deref(), &persisted);
                        // Stored on a thread of its own: this one hands the
                        // copy to the window it is pasted in.
                        if let Some(storing) = storing {
                            let d = d.clone();
                            std::thread::spawn(move || {
                                let _storing = storing;
                                store_clip_bytes(&d, &persisted, "", at);
                            });
                        }
                    }
                    Ok(ClipCmd::ReceiveAfterHint {
                        offer_gen,
                        mimes,
                        at,
                    }) => {
                        if state.offer_gen == offer_gen && state.current_offer.is_some() {
                            for mime in mimes {
                                state.start_receive_payload(mime, at, &conn);
                            }
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                }
            }
            queue
                .dispatch_pending(&mut state)
                .map_err(|e| format!("Wayland dispatch failed: {e}"))?;
            if state.finished {
                break;
            }
            let need_flush = match conn.flush() {
                Ok(()) => false,
                Err(WaylandError::Io(io)) if io.kind() == ErrorKind::WouldBlock => true,
                Err(e) => return Err(format!("Wayland flush failed: {e}")),
            };
            let Some(guard) = queue.prepare_read() else {
                continue;
            };
            let mut wl_events = libc::POLLIN;
            if need_flush {
                wl_events |= libc::POLLOUT;
            }
            let mut pfds = [
                libc::pollfd {
                    fd: guard.connection_fd().as_raw_fd(),
                    events: wl_events,
                    revents: 0,
                },
                libc::pollfd {
                    fd: wake.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: `pfds` holds two valid `pollfd` entries.
            let rc = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, -1) };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                drop(guard);
                if err.kind() == ErrorKind::Interrupted {
                    continue;
                }
                return Err(format!("Wayland poll failed: {err}"));
            }
            if pfds[1].revents != 0 {
                wake.drain();
            }
            if (pfds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0
                && (pfds[0].revents & libc::POLLIN) == 0
            {
                drop(guard);
                return Err("Wayland clipboard connection closed".into());
            }
            if (pfds[0].revents & libc::POLLIN) != 0 {
                match guard.read() {
                    Ok(_) => {}
                    Err(WaylandError::Io(io)) if io.kind() == ErrorKind::WouldBlock => {}
                    Err(e) => return Err(format!("Wayland read failed: {e}")),
                }
            } else {
                drop(guard);
            }
            queue
                .dispatch_pending(&mut state)
                .map_err(|e| format!("Wayland dispatch failed: {e}"))?;
        }
        Err("Wayland data-control device finished".into())
    }

    fn run_watcher(d: Shared, rx: mpsc::Receiver<ClipCmd>, wake: Arc<EventFd>) {
        let active_readers = Arc::new(AtomicUsize::new(0));
        let active_writers = Arc::new(AtomicUsize::new(0));
        let mut backoff = 1u64;
        let mut last_problem: Option<String> = None;
        loop {
            let started = Instant::now();
            match run_session(
                &d,
                &rx,
                &wake,
                &active_readers,
                &active_writers,
                &mut last_problem,
            ) {
                Ok(()) => return,
                Err(why) => {
                    if last_problem.as_deref() != Some(why.as_str()) {
                        eprintln!("concourse: {why}");
                        last_problem = Some(why.clone());
                    }
                    daemon::set_watcher(&d, Some(why));
                    if started.elapsed() > Duration::from_secs(60) {
                        backoff = 1;
                    }
                    if !wait_backoff(&rx, &wake, Duration::from_secs(backoff)) {
                        return;
                    }
                    backoff = (backoff * 2).min(30);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::{ClipboardHandle, probe_data_control, spawn};
#[cfg(target_os = "linux")]
pub(crate) use linux::{connect_wayland, roundtrip_timeout};

#[cfg(not(target_os = "linux"))]
#[derive(Clone)]
pub struct ClipboardHandle;

#[cfg(not(target_os = "linux"))]
impl ClipboardHandle {
    pub fn copy(&self, _data: Vec<u8>, _mime: Option<String>) -> Result<(), String> {
        Err("native Wayland clipboard is only supported on Linux".into())
    }
}

#[cfg(not(target_os = "linux"))]
pub fn spawn(_d: Shared) -> ClipboardHandle {
    ClipboardHandle
}

#[cfg(not(target_os = "linux"))]
pub fn probe_data_control() -> Result<Option<&'static str>, String> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mimes(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn select_mimes_picks_text_and_image_independently_with_fallbacks() {
        assert_eq!(
            select_mimes(&mimes(&["text/plain", "image/png", "UTF8_STRING"])),
            vec!["text/plain".to_string(), "image/png".to_string()]
        );
        assert_eq!(
            select_text_mime(&mimes(&[
                "UTF8_STRING",
                "text/plain",
                "text/plain;charset=utf-8"
            ])),
            Some("text/plain;charset=utf-8".to_string())
        );
        assert_eq!(
            select_text_mime(&mimes(&["UTF8_STRING", "text/plain"])),
            Some("text/plain".to_string())
        );
        assert_eq!(
            select_text_mime(&mimes(&["UTF8_STRING"])),
            Some("UTF8_STRING".to_string())
        );
        assert_eq!(
            select_text_mime(&mimes(&["text/uri-list"])),
            Some("text/uri-list".to_string())
        );
        assert_eq!(select_text_mime(&mimes(&["text/html"])), None);
        assert_eq!(select_text_mime(&mimes(&["text/_moz_htmlcontext"])), None);
        assert_eq!(select_text_mime(&mimes(&["text/x-moz-url"])), None);
        assert_eq!(
            select_image_mime(&mimes(&["image/jpeg"])),
            Some("image/jpeg".to_string())
        );
        assert_eq!(
            select_image_mime(&mimes(&["image/webp"])),
            Some("image/webp".to_string())
        );
        assert_eq!(
            select_image_mime(&mimes(&["image/gif"])),
            Some("image/gif".to_string())
        );
        assert_eq!(select_image_mime(&mimes(&["application/pdf"])), None);
    }

    #[test]
    fn decide_selection_skips_owned_and_checks_password_hint() {
        assert_eq!(decide_selection(&[]), SelectionAction::Skip);
        assert_eq!(
            decide_selection(&mimes(&["text/plain", OWNED_MIME])),
            SelectionAction::Skip
        );
        assert_eq!(
            decide_selection(&mimes(&["text/html"])),
            SelectionAction::Skip
        );
        assert_eq!(
            decide_selection(&mimes(&["text/plain;charset=utf-8"])),
            SelectionAction::Receive(vec!["text/plain;charset=utf-8".to_string()])
        );
        assert_eq!(
            decide_selection(&mimes(&["text/plain", PASSWORD_HINT_MIME])),
            SelectionAction::CheckHintThenReceive(vec!["text/plain".to_string()])
        );
        assert_eq!(
            decide_selection(&mimes(&["image/png", PASSWORD_HINT_MIME])),
            SelectionAction::CheckHintThenReceive(vec!["image/png".to_string()])
        );
        assert_eq!(
            decide_selection(&mimes(&["text/plain", "image/png", PASSWORD_HINT_MIME])),
            SelectionAction::CheckHintThenReceive(vec![
                "text/plain".to_string(),
                "image/png".to_string()
            ])
        );
    }

    #[test]
    fn password_hint_fails_closed_unless_public() {
        assert!(is_secret_hint(None));
        assert!(is_secret_hint(Some(b"")));
        assert!(is_secret_hint(Some(b"secret")));
        assert!(is_secret_hint(Some(b"secret\n")));
        assert!(is_secret_hint(Some(b"1")));
        assert!(is_secret_hint(Some(b"unknown")));
        assert!(!is_secret_hint(Some(b"public")));
        assert!(!is_secret_hint(Some(b" public\r\n\0")));
        assert!(!is_secret_hint(Some(b"PUBLIC")));
    }

    #[test]
    fn copy_mimes_always_tags_owned_marker() {
        assert_eq!(
            copy_mimes(None),
            vec![
                "text/plain;charset=utf-8",
                "text/plain",
                "UTF8_STRING",
                OWNED_MIME,
            ]
        );
        assert_eq!(copy_mimes(Some("image/png")), vec!["image/png", OWNED_MIME]);
        assert_eq!(
            copy_mimes(Some("")),
            vec![
                "text/plain;charset=utf-8",
                "text/plain",
                "UTF8_STRING",
                OWNED_MIME,
            ]
        );
    }

    #[test]
    fn sensitive_clip_is_not_persisted() {
        assert!(holds_secret(b"ghp_abcdefghijklmnopqrstuvwxyz0123456789"));
        assert!(holds_secret(
            b"  -----BEGIN OPENSSH PRIVATE KEY-----\nabc\n  "
        ));
        assert!(!holds_secret(b"echo hello world"));
        assert!(!holds_secret(b"/home/nate/Sites/concourse/crates"));
    }
}
