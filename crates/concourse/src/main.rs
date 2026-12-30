//! `concourse`: opens the box, answers dmenus, and runs the daemon and the
//! waybar lamp.

mod board;
mod cli;
mod clipboard;
mod daemon;
mod lamp;
mod paste;
mod store;

const HELP: &str = "concourse: one box for apps, binds, tasks, files, windows and the clipboard

Usage:
  concourse [MODE] [--query TEXT]   open the box (closes it when it is open on that mode)
                                    MODE: all, apps, files, clip, notes, capture, windows,
                                    symbols, power, yard, telegraph, logbook, memory, mark, add, calc, run
  concourse toggle [MODE] [--alt-tab]
                                    the same; --alt-tab: releasing Alt picks (windows)
  concourse open [MODE] [--query TEXT]
                                    open it, never close
  concourse hide                    close the box
  concourse --dmenu [--index] [--placeholder TEXT]
                                    pick one line of stdin; prints it as it was sent
                                    (--index: its number from 0); exit 1 when closed
  concourse clip pause [SPAN]       stop recording clipboard history (30m, 2h; none: until resumed)
  concourse clip resume             record again
  concourse clip toggle             pause for 30 min, or resume (the lamp's right click)
  concourse clip ls [--json]        what history holds, newest first
  concourse clip clear              forget everything that is not pinned
  concourse reindex                 rebuild the file index now
  concourse memory [index|search|stats|--window]
                                    index or search cross-agent transcripts (Claude, AG, T3)
  concourse status [--json]         the daemon's state
  concourse doctor                  check the setup (exits 1 when something is broken)
  concourse restart                 restart the daemon and the box (after an upgrade)
  concourse bar                     the waybar module (prints JSON lines)
  concourse daemon                  run the daemon in the foreground
  concourse --version

In the box: : clipboard  / files  ; notes  ++ / ;+ capture  ? logbook  ?? memory  ?+ mark note
  . symbols  $ windows  ! notifications  + new task  = math  > shell line  @TIME yard schedule";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = run(&args);
    std::process::exit(code);
}

fn run(args: &[String]) -> i32 {
    let first = args.first().map(String::as_str);
    match first {
        Some("--version" | "-V") => {
            println!("concourse {}", concourse_core::VERSION);
            0
        }
        Some("--help" | "-h" | "help") => {
            println!("{HELP}");
            0
        }
        Some("--dmenu" | "dmenu" | "-d") => cli::dmenu(&args[1..]),
        Some("daemon") => daemon::run(),
        Some("bar") => lamp::run(),
        Some("__store") => store::run(),
        Some("clip") if args.len() > 1 => cli::clip(&args[1..]),
        Some("memory" | "mem" | "recall") if args.len() > 1 => cli::memory(&args[1..]),
        Some("reindex") => cli::reindex(),
        Some("status") => cli::status(args.iter().any(|a| a == "--json")),
        Some("doctor") => cli::doctor(),
        Some("restart") => cli::restart(),
        Some("hide") => board::send_simple(&concourse_core::protocol::BoardCmd::Hide),
        Some("toggle") => cli::open(&args[1..], true),
        Some("open") => cli::open(&args[1..], false),
        _ => cli::open(args, true),
    }
}
