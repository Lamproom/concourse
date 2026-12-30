<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/Lamproom/brand/main/lockups/concourse-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/Lamproom/brand/main/lockups/concourse-light.svg">
    <img alt="Concourse" src="https://raw.githubusercontent.com/Lamproom/brand/main/lockups/concourse-dark.svg" height="64">
  </picture>
</p>

<p align="center">
  <img src="docs/assets/hero.svg" width="100%" alt="A dark desktop under a floating Gantry bar of frosted pills, with Neovide and kitty side by side on ~/Sites/ledger and Switchyard's lamp red. Super+D opens Concourse in the middle of the screen: a search box, a card for Standup in 28 minutes, a red card that says 1 failed, ledger: tests, and recent rows. Typing led lists the failed Switchyard task, the ledger repo with its branch and open tasks, a Waybill task, the Neovide window and ledger.toml in one list, each tagged at the right, with a footer that says Enter runs it and Ctrl+Enter shows its log. Enter closes the box and runs the tests again: Switchyard's lamp turns amber, then green. The arrow in the bar slides out the quiet lamps, and a click on the clipboard among them opens the clipboard history out of it: a cargo test command, an image, a token marked as a secret to be forgotten soon, a line from Slack and a pinned color. A click on the command pastes it into kitty.">
</p>

<!-- docs -->
<p align="center"><a href="https://lamproom.github.io/concourse/"><b>Docs</b></a>: setup, every command and every config key, on one page.</p>
<!-- /docs -->

<p align="center">
  <b>One box for apps, binds, tasks, repos, files, windows and the clipboard.</b><br>
  Super+D, a few letters, Enter.
</p>

<p align="center">
  <a href="https://github.com/Lamproom/concourse/releases/latest"><img src="https://img.shields.io/github/v/release/Lamproom/concourse?color=88c0d0&amp;label=release" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/niri%20%C2%B7%20Hyprland%20%C2%B7%20sway-Linux%20%C2%B7%20Wayland-a3be8c" alt="niri, Hyprland and sway; Linux with Wayland">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-b48ead" alt="MIT license"></a>
</p>

A concourse is the station hall every platform opens onto. In Lamproom it is
the launcher: [Switchyard](https://github.com/Lamproom/switchyard) tasks,
[Waybill](https://github.com/Lamproom/waybill) cards and the other lamps are
rows in the same box as your apps.

## Why

I used walker. It worked, but its backend (elephant) was the largest daemon
on my desktop at 385 MB: 217 MB of that was 25 Go plugins mapped into
memory, and most of the rest was an index of 427,000 files, a third of them
in `~/go/pkg`. Over six weeks I had used it for 42 app launches, 16 file
searches and 5 clipboard lookups. And none of it knew about my tasks,
builds or meetings.

Concourse's daemon holds clipboard history and the file index and stays
small. The box is GTK, like every other drawer in the suite, and leaves
memory 90 seconds after it closes (`board.linger`; the suite's
`idle_exit_secs`, when set, decides for every drawer).

## The box

Type and it searches everything at once: apps, niri or Hyprland key binds (by
their descriptions, with the keys shown), Switchyard tasks with their last
result, open Waybill cards, git repos under `~/Sites`, windows, the lamps'
verbs (join the meeting, pause the music, connect the VPN), power, and the
top few files. With nothing typed it shows what you usually pick at this
hour, and cards for the next meeting, red Switchyard tasks, what is playing
and a live recording (F1 to F4).

Whether the screen dims behind the open box follows the suite's setting
(`scrim` under `[board]` overrides it). The box pairs an XL Comfort list or grid with a live
right-hand preview pane for clipboard items (images, color swatches, URLs,
expiring secrets with a reveal toggle, and text), files, notes (native
Markdown blocks with match highlights and heading chips), quick-capture diffs,
Logbook meetings (briefs, marks/asides, cleaned transcripts, and live
recording status), windows, repos, Switchyard tasks, and binds. A clickable
mode rail at the top mirrors Tab: All, Power, Clipboard, Files, Notes,
Logbook, Windows, Symbols, and Yard (with a red dot when a Switchyard task
has failed or a Logbook recording is live). Symbols opens an 8-column visual grid
with category pills and a glyph inspector; All apps opens a 3-column card
grid with A-Z jump pills.

The last row, All apps, lists every app A to Z, so you can get to one with
only a mouse, or without its name (`concourse apps` opens it directly). A
click on the mode's chip, or Backspace, goes back.

Tab goes from search to the power screen, then the clipboard, files, windows,
symbols and Switchyard, and back to search; Shift+Tab goes the other way. So
Super+D, Tab is the power screen and Super+D, Shift+Tab is Switchyard. The
footer names the next one.

A prefix narrows it to one source:

| Prefix | Mode | |
|---|---|---|
| `:` | clipboard | text and images, newest first |
| `/` | files | the index, fresh and at-work paths first |
| `.` | symbols | emoji with GTK's keywords, arrows, math, Greek |
| `$` | windows | grouped by workspace; `board.agent_workspace` names your agents' |
| `!` | notifications | Telegraph's, `!2d deploy` for two days |
| `;` | notes | titles, headings, tags and text in `~/Sites/notes` with live Markdown preview |
| `++` / `;+` | capture | append to `@note#heading` (`@"two words"#heading` when the name has spaces), create `/folder/slug`, or add to `inbox.md` |
| `?` | logbook | browse meetings, Timetable titles, marks, briefs and transcript hits |
| `?+` | mark note | drop a timestamped mark with a short aside into a live Logbook meeting |
| `+` | new task | `+fix the lamp project:tannoy +bug`; the project comes from the focused terminal's repo |
| `=` | math | `2^10 + 15% of 80`, `72F to C`, `255 to hex` |
| `>` | shell | Enter runs it quietly, Ctrl+Enter in the terminal |
| `#` | Switchyard | only its tasks, as rows |

Sums and conversions work without the `=` too. A conversion is an amount, `to`
or `in`, and what you want; Enter copies the result without its unit.

| Converts | Between | |
|---|---|---|
| temperature | C, F, K | `72F to C` |
| storage | B, KB to PB, KiB to PiB | `3.4 GiB to MB` |
| length | mm, cm, m, km, in, ft, yd, mi | `68 in to cm` |
| mass | mg, g, kg, oz, lb | `2.5 kg to lb` |
| whole numbers | hex, bin, oct, dec | `255 to hex`, `0xff to dec` |
| frame time | ms, fps, hz | `16.67ms to fps` |
| clock time | zones, `UTC+2`, `local` | `2pm PST to CET`, `now in UTC` |

A zone's abbreviation is a fixed offset: PST is UTC-8 in July too, when Seattle
is on PDT. `ET`, `CT`, `MT` and `PT` follow US daylight time, and a time without
a zone is yours. `CST`, `IST` and `BST` are the US, Indian and British ones.

A Switchyard task with ` @fri 17:30` after its name runs then. A task that
asks before it runs or stops asks here too: a second Enter, or Switchyard's own
board when it wants its name typed.

Every row has more than one thing to do. Enter is the main one, and
Ctrl+Enter, Shift+Enter and Ctrl+letter do the rest: a repo opens a
terminal there, the editor or the folder; a task shows its log in the terminal (Ctrl+Enter),
acks (Ctrl+A) or stops (Ctrl+S); a clip pins (Ctrl+P) or forgets (Ctrl+D);
a window comes here (Shift+Enter) or closes (Ctrl+W). Alt+Enter lists them all,
and on a file row opens an inline Open with picker (Ctrl+D sets the default
through `lamproom defaults set`).
The footer always says what the keys do to the selected row. A failure that
comes after the box has closed arrives as a notification.

### The power screen

`concourse power` is tiles instead of rows: eight things that never change,
each with its own drawing and its own place. The top four keep the session
(lock, screens off, hold the idle line, screensaver) and take one Enter. The
bottom four leave it (suspend, log out, reboot, shut down) and take two
within 4 seconds. Over them it says what would be cut off, before you press
anything: a build, a recording, a package update, a drive still writing. The
second press looks again, and asks once more about anything new. Holding Enter down or double-clicking does not count as
the second press.

The arrows go between tiles. Letters pick the best match and dim the rest,
and no tile moves. Hold and the screensaver are there while
[Layover](https://github.com/Lamproom/layover) runs. Lock uses
`loginctl lock-session` while Layover runs and `layover lock` otherwise.
Screens off uses `layover dark`. Both `layover` commands need a Layover that
has them. Log out ends the session of whichever compositor runs (Hyprland,
sway or niri).

Put it on a key or a bar button with `concourse toggle power`. For rows
instead, set `view = "list"` under `[screens.power]` in the config.

### The Switchyard screen

`concourse yard` (or Shift+Tab from search) is every Switchyard task as a
small tile, with the box wider to fit four a row. What needs you comes first,
under Now: failed, then missed, then waiting for your approval, then running,
then waiting its turn. The rest
sit under their first tag, the tags with number keys first, then the untagged
under Other and the shelf last.

A tile has its name, how it last went ("Passed 2h ago · 4.9s", "Failed 6h
ago: 2 tables differ"), its last eight runs as bars (taller took longer, red
failed), and its branch with uncommitted files (●), commits to push (↑) and
to pull (↓). The corner says when it runs next, "asks" or "heavy". A running
task shows its step, its clock against its usual length and the memory it
holds, with a line along the bottom that fills as it goes; a queued one has a
dashed line and its place in line. Over the tiles, each machine's lamp says
what it runs. It asks Switchyard again every two seconds while it is open, and
when Switchyard stops answering it says when it last heard and stops the clocks.

The keys are the task rows': Enter runs, Ctrl+Enter shows the log, Ctrl+A
acks a failure, Ctrl+S stops. With nothing typed, 1 to 9 run the task with
that number key. Letters dim the tiles that do not match, as on the power
screen.

Apps start in their own systemd scope, so they are not the box's children
and the OOM killer sees each one alone.

## Clipboard history

The daemon watches and serves the Wayland clipboard directly using
`ext-data-control-v1` (with `zwlr-data-control-v1` fallback). It skips what
password managers mark sensitive, keeps what looks like a token or a key
for 10 minutes only, and keeps 200 entries or 512 MB, whichever comes first.
Pinned ones never go, a pinned token included, until you unpin them. Tokens are
masked in the list, and only you can read the folder they are in. Enter
on a clip pastes it into the window you came from via
`zwp-virtual-keyboard-v1` (Ctrl+Shift+V in a terminal; falls back to
`wtype`, `ydotool`, or `dotool` when needed); Ctrl+Enter only copies.

The lamp in Gantry or waybar says whether it is recording: dim while it is, amber
while a screen share hides previews or you paused it, red when the watcher
is down. A click opens the history under the lamp; a right click pauses it for 30
minutes or resumes it. Its tooltip also says which keys open the launcher.

While the screen is shared or recorded, clipboard, window and notification
rows are blurred, and what is blurred is stand-in text, so a recording has
nothing to recover. Their keys still work. After a share in the last four
hours, each open blurs them for a moment until the daemon says no share
started. Apps, binds, tasks, repos and files are never blurred.

The daemon hears of a share from PipeWire (portal casts: a call, OBS), from
[Logbook](https://github.com/Lamproom/logbook) (its screen recordings) and
from the compositor (programs that copy the screen themselves, on Hyprland
and niri). When PipeWire does not answer, `concourse doctor` fails, the log
says why, and each open blurs those rows for a moment, as after a share.

## Scripts

`concourse --dmenu` reads lines on stdin and prints the one you pick
exactly as it was sent (leading spaces and all), or its number with
`--index`. Closing the box exits 1.

    git branch --format='%(refname:short)' | concourse --dmenu --placeholder Branch

## Install

**On Arch**, add [Lamproom/pkgbuilds](https://github.com/Lamproom/pkgbuilds#install) to your paru config once, then:

```sh
paru -Sy --pkgbuilds && paru -S lamproom-concourse-bin
systemctl --user enable --now concourse.service
```

    sudo pacman -S --needed gtk4 gtk4-layer-shell libpipewire clang
    git clone https://github.com/Lamproom/concourse.git ~/Sites/concourse
    cd ~/Sites/concourse && cargo build --release
    install -Dm755 target/release/concourse target/release/concourse-board -t ~/.local/bin/
    concourse doctor

The daemon starts the first time the bar runs `concourse bar`. To start it
with the session instead, copy `packaging/systemd/concourse.service` to
`~/.config/systemd/user/`, set `ExecStart=%h/.local/bin/concourse daemon`
and `systemctl --user enable --now concourse`. With the unit enabled,
`concourse restart` goes through systemd.

`packaging/examples/` has the Hyprland binds (Super+D, Super+V for files,
Super+Alt+V for the clipboard, Super+O for symbols, Alt+Tab), the waybar
lamp, a launcher button for the start of the bar, a power button, their colors, and `config.toml` with every default.

## Configuration

`~/.config/concourse/config.toml`; every key is optional and
`packaging/examples/config.toml` explains each one. The ones people change:
`files.roots` and `files.exclude` (what the index covers; local disks mounted
under a root are read, network shares are not), `repos.roots`,
`launch.terminal`, `launch.editor_workspace` (where notes open),
`board.agent_workspace`, `clip.paste`, `clip.max_mb`, `board.width`,
`board.scrim`, `board.linger` and `screens.power.view`. A config that does not
parse is reported in the box, and the defaults run.

The box takes the suite's look from bar-anchor. Restyle every drawer in
`~/.config/bar-anchor/style.css` or only this one in
`~/.config/concourse/style.css`.

## License

MIT
