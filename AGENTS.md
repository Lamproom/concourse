# Concourse

The README is the tour. Concourse is Lamproom's launcher (LR-18): the box,
the clipboard daemon and the waybar lamp.

## Crates

- `bar-anchor` is the shared [bar-anchor](https://github.com/Lamproom/bar-anchor)
  crate, pinned by tag in the root `Cargo.toml`. The window, its placement,
  the open motion and the click outside are `bar_anchor::drawer`'s.
- `concourse-core`: everything that can be a pure function. Rows from each
  source (`rows.rs` decides what a row shows and does; `item.rs` is the
  model), query parsing (`query.rs`), ranking (`matcher.rs`, nucleo),
  history (`history.rs`), the clipboard store (`clip.rs`), the file index
  (`files.rs`), Hyprland binds and windows (`hypr.rs`), the power screen
  (`power.rs`), tile rows and arrow keys (`tiles.rs`), the drawn icons'
  paths (`art.rs`), the lamps' JSON
  (`lamps.rs`), the share verdict (`share.rs`), the socket protocol and the
  bar line. No UI. `proc.rs` is the one place that starts processes.
- `concourse`: the CLI, the daemon (`daemon.rs`: native Wayland clipboard
  watcher and selection owner in `clipboard.rs`, the screen share watch, the
  native `ignore` file indexer, and `zwp-virtual-keyboard-v1` paste chords in
  `paste.rs`) and the waybar module. `__store` remains for backwards
  compatibility.
- `concourse-board`: the GTK4 box. `sources.rs` reads each source on a
  thread; `board.rs` draws rows and handles keys; `tiles.rs` draws the tile
  view; `act.rs` runs actions.

A new kind of row belongs in `rows.rs` with a test; the box only gathers
data and draws what `rows.rs` returns.

## Build and test

`cargo build --workspace --locked`, `cargo test --workspace --locked`,
`cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all`.
CI also runs `cargo deny check`.

A release is a `build: X.Y.Z` commit (the workspace version and the lock)
with its notes in `docs/releases/X.Y.Z.md`, written for users, then the tag
`vX.Y.Z`. `.github/workflows/release.yml` calls bar-anchor's shared release
workflow. `.githooks/pre-push` is a verbatim copy of bar-anchor's
`tools/pre-push`: change it there and copy it back.

## Isolation

The machine you work on runs an installed Concourse. Point a dev build
elsewhere with `CONCOURSE_RUNTIME_DIR` (keep it short: a Unix socket path
must fit in 108 bytes), `CONCOURSE_STATE_DIR`, `CONCOURSE_CACHE_DIR` and
`CONCOURSE_CONFIG_DIR`.

Never open the dev box on the real desktop: it is an overlay that takes the
keyboard. See it with GTK's broadway backend instead, which draws nothing on
screen:

    gtk4-broadwayd :7 &
    GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 CONCOURSE_RUNTIME_DIR=/tmp/cc \
      target/debug/concourse-board --shoot /tmp/cc/box.png --mode files --query notes

`--shoot` opens a plain window, waits for the sources, saves the panel as a
PNG and quits. The CLI talks to a broadway box the same way
(`concourse open`, `concourse hide`, `concourse --dmenu`). Before pressing
anything on the power screen of a dev box, put stubs of `systemctl`,
`loginctl` and `layover` first in its `PATH`: they are real. No stub stops
Log out: it asks the compositor on its socket, so never confirm it there.

## The installed copy

This desk runs the released package, `lamproom-concourse-bin` from
[Lamproom/pkgbuilds](https://github.com/Lamproom/pkgbuilds), in `/usr/bin`. After a
release is published:

```sh
gh workflow run update.yml -R Lamproom/pkgbuilds   # or wait up to two hours
paru -Sy --pkgbuilds && paru -S lamproom-concourse-bin
```

Never copy a build into `~/.local/bin`: a shell would find that one and the
bar the other. Test a build from `target/`, isolated as above.
