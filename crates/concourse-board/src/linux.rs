//! Startup: one box per runtime folder, its socket, the config watch, and
//! the message loop. bar-anchor's `boot` does what every drawer shares.

use crate::board::{Board, Msg};
use bar_anchor::boot;
use concourse_core::paths;
use concourse_core::protocol::BoardCmd;
use gtk::glib;
use gtk::prelude::*;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;

/// Exit code when another box holds the lock.
const TAKEN: i32 = 75;

pub fn main() -> glib::ExitCode {
    if boot::version_flag("concourse-board", concourse_core::VERSION) {
        return glib::ExitCode::SUCCESS;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let shoot = flag("--shoot").map(std::path::PathBuf::from);
    let open_with = flag("--open-with").map(std::path::PathBuf::from);
    let window_mode = args.iter().any(|a| a == "--window");
    let mode = flag("--mode")
        .and_then(|m| concourse_core::query::Mode::from_word(&m))
        .unwrap_or(if window_mode {
            concourse_core::query::Mode::Memory
        } else {
            concourse_core::query::Mode::default()
        });
    let query = flag("--query").unwrap_or_default();
    if window_mode {
        let app = boot::application("io.github.nathanielinman.ConcourseMemory");
        let shoot_c = shoot.clone();
        boot::on_activate_once(&app, move |app| {
            let (tx, rx) = async_channel::unbounded::<Msg>();
            let board = Board::new(app, tx.clone(), true, true);
            if let Some(out) = shoot_c.clone() {
                board.shoot(out, mode, &query, open_with.clone());
            } else {
                board.open_standalone(mode, &query);
            }
            boot::on_terminate({
                let (drawer, app, saver) =
                    (board.drawer().clone(), app.clone(), board.history_saver());
                move || {
                    saver.flush();
                    drawer.quit(&app);
                }
            });
            let watches = {
                let tx = tx.clone();
                boot::watch_files([paths::config_file()], move || {
                    let _ = tx.send_blocking(Msg::ConfigChanged);
                })
            };
            boot::run_loop(rx, watches, move |msg| board.handle(msg));
        });
        return app.run_with_args::<&str>(&[]);
    }
    if let Err(e) = std::fs::create_dir_all(paths::runtime_dir()) {
        eprintln!("concourse-board: {}: {e}", paths::runtime_dir().display());
        return glib::ExitCode::FAILURE;
    }
    let lock = match OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths::board_lock())
    {
        Ok(f) => f,
        Err(e) => {
            eprintln!("concourse-board: {e}");
            return glib::ExitCode::FAILURE;
        }
    };
    if lock.try_lock().is_err() {
        eprintln!("concourse-board: a box is already running");
        return glib::ExitCode::from(TAKEN as u8);
    }
    let _ = std::fs::remove_file(paths::board_socket());
    let listener = match UnixListener::bind(paths::board_socket()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("concourse-board: {}: {e}", paths::board_socket().display());
            return glib::ExitCode::FAILURE;
        }
    };
    let app = boot::application("io.github.nathanielinman.Concourse");
    let shoot_c = shoot.clone();
    boot::on_activate_once(&app, move |app| {
        let shoot = shoot_c;
        if !bar_anchor::drawer::layer_shell_available() {
            eprintln!("concourse-board: this compositor does not support wlr-layer-shell");
        }
        let (tx, rx) = async_channel::unbounded::<Msg>();
        let board = Board::new(app, tx.clone(), shoot.is_some(), false);
        let drawers = boot::join_drawers_when("concourse", board.drawer().open_flag(), &tx, || {
            Msg::OtherDrawerOpened
        });
        if let Some(out) = shoot.clone() {
            board.shoot(out, mode, &query, open_with.clone());
        }
        boot::on_terminate({
            let (drawer, app, saver) = (board.drawer().clone(), app.clone(), board.history_saver());
            move || {
                saver.flush();
                drawer.quit(&app);
            }
        });
        let watches = {
            let tx = tx.clone();
            boot::watch_files([paths::config_file()], move || {
                let _ = tx.send_blocking(Msg::ConfigChanged);
            })
        };
        {
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut line = String::with_capacity(256);
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    line.clear();
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                    if BufReader::with_capacity(1024, &stream)
                        .read_line(&mut line)
                        .unwrap_or(0)
                        == 0
                    {
                        continue;
                    }
                    let _ = stream.set_read_timeout(None);
                    match serde_json::from_str::<BoardCmd>(line.trim()) {
                        Ok(cmd) => {
                            if tx.send_blocking(Msg::Cmd(cmd, stream)).is_err() {
                                return;
                            }
                        }
                        Err(e) => eprintln!("concourse-board: {e}: {}", line.trim()),
                    }
                }
            });
        }
        boot::run_loop(rx, (lock, drawers, watches), move |msg| board.handle(msg));
    });
    let code = app.run_with_args::<&str>(&[]);
    let _ = std::fs::remove_file(paths::board_socket());
    code
}
