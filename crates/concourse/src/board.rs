//! Talking to the box (`concourse-board`): one command per connection, and
//! for a dmenu the answer on the same connection. The box is started when
//! it is not running.

use concourse_core::paths;
use concourse_core::protocol::{BoardCmd, Picked};
use serde::Serialize;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

fn connect() -> Option<UnixStream> {
    UnixStream::connect(paths::board_socket()).ok()
}

fn write_json_line(s: &mut UnixStream, value: &impl Serialize) -> Result<(), String> {
    let mut buf = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    buf.push(b'\n');
    s.write_all(&buf).map_err(|e| e.to_string())
}

/// Connects, starting the box when nothing answers.
pub fn connect_or_start() -> Result<UnixStream, String> {
    if let Some(s) = connect() {
        return Ok(s);
    }
    let board = paths::sibling("concourse-board");
    concourse_core::proc::detach(&[board.display().to_string()], None)
        .map_err(|e| format!("{}: {e}", board.display()))?;
    const BACKOFF_MS: [u64; 5] = [2, 4, 8, 15, 20];
    let mut waited_ms = 0u64;
    let mut step = 0usize;
    while waited_ms < 3000 {
        let ms = BACKOFF_MS[step.min(BACKOFF_MS.len() - 1)];
        std::thread::sleep(Duration::from_millis(ms));
        waited_ms += ms;
        step += 1;
        if let Some(s) = connect() {
            return Ok(s);
        }
    }
    Err("the box did not start; concourse doctor says why".into())
}

pub fn send(cmd: &BoardCmd) -> Result<UnixStream, String> {
    let mut s = connect_or_start()?;
    write_json_line(&mut s, cmd)?;
    Ok(s)
}

/// Sends a command that needs no answer. Exit code.
pub fn send_simple(cmd: &BoardCmd) -> i32 {
    if matches!(cmd, BoardCmd::Hide | BoardCmd::Quit) {
        let Some(mut s) = connect() else {
            return 0;
        };
        return match write_json_line(&mut s, cmd) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("concourse: {e}");
                1
            }
        };
    }
    match send(cmd) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("concourse: {e}");
            1
        }
    }
}

#[derive(Serialize)]
struct DmenuWire<'a> {
    cmd: &'static str,
    lines: &'a [&'a str],
    placeholder: &'a str,
    index: bool,
}

/// Streams a dmenu request directly from borrowed line slices and waits for the pick.
pub fn dmenu_stream(lines: &[&str], placeholder: &str, index: bool) -> Result<Picked, String> {
    let mut s = connect_or_start()?;
    {
        let mut w = BufWriter::with_capacity(64 * 1024, &mut s);
        serde_json::to_writer(
            &mut w,
            &DmenuWire {
                cmd: "dmenu",
                lines,
                placeholder,
                index,
            },
        )
        .map_err(|e| e.to_string())?;
        w.write_all(b"\n").map_err(|e| e.to_string())?;
        w.flush().map_err(|e| e.to_string())?;
    }
    let mut r = BufReader::with_capacity(1024, s);
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return Ok(Picked {
                line: None,
                index: None,
            });
        }
        if let Ok(p) = serde_json::from_str::<Picked>(line.trim()) {
            return Ok(p);
        }
        // `{"ok":true}` first; the pick follows.
    }
}

/// Asks a running box to leave (an upgrade). Nothing when none runs.
pub fn quit() {
    if let Some(mut s) = connect() {
        let _ = write_json_line(&mut s, &BoardCmd::Quit);
    }
}
