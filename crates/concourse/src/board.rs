//! Talking to the box (`concourse-board`): one command per connection, and
//! for a dmenu the answer on the same connection. The box is started when
//! it is not running.

use concourse_core::paths;
use concourse_core::protocol::{BoardCmd, Picked};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

fn connect() -> Option<UnixStream> {
    UnixStream::connect(paths::board_socket()).ok()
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
    writeln!(s, "{}", serde_json::to_string(cmd).unwrap()).map_err(|e| e.to_string())?;
    Ok(s)
}

/// Sends a command that needs no answer. Exit code.
pub fn send_simple(cmd: &BoardCmd) -> i32 {
    if matches!(cmd, BoardCmd::Hide | BoardCmd::Quit) && connect().is_none() {
        return 0;
    }
    match send(cmd) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("concourse: {e}");
            1
        }
    }
}

/// Sends a dmenu and waits for the pick.
pub fn dmenu(cmd: &BoardCmd) -> Result<Picked, String> {
    let s = send(cmd)?;
    let mut r = BufReader::new(s);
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
        let _ = writeln!(s, "{}", serde_json::to_string(&BoardCmd::Quit).unwrap());
    }
}
