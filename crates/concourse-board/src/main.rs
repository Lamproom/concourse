//! `concourse-board`: the box. A GTK4 layer-shell window that `concourse`
//! starts on the first open and that stays a little while after it closes,
//! so the next open is instant.

#![cfg_attr(not(target_os = "linux"), allow(unused))]

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("concourse-board is the Linux (Wayland layer-shell) box");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod act;
#[cfg(target_os = "linux")]
mod board;
#[cfg(target_os = "linux")]
mod emoji;
#[cfg(target_os = "linux")]
mod footer;
#[cfg(target_os = "linux")]
mod grid;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod preview;
#[cfg(target_os = "linux")]
mod sources;
#[cfg(target_os = "linux")]
mod tiles;

#[cfg(target_os = "linux")]
fn main() -> gtk::glib::ExitCode {
    linux::main()
}
