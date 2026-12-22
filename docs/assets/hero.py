#!/usr/bin/env python3
"""Writes docs/assets/hero.svg: the README's animated hero.

A 15 second loop on the suite's desk, the same Tuesday afternoon every
Lamproom hero shows, under the real waybar. Switchyard's lamp is red: the
ledger's tests failed. Super+D opens the box over the desk, with the next
meeting and the red task as cards. Three letters, "led", and the failed
task, the repo, a Waybill card, the editor's window and a file are rows in
one list. Enter runs the task again: the lamp goes amber, then green. A
click on the clipboard lamp opens the history out of it: text, an image and
a token that will be forgotten soon. A click on a clip pastes it into kitty,
the window it came from.

The bar, the drawer's look and the desk come from dot-files' herokit
(docs/bar/herokit, beside this checkout; DOT_FILES=<dir> points elsewhere):
the bar is drawn from the real waybar config, the box's sizes and colors
from bar-anchor's look.css and palette.rs and from this repo's
crates/concourse-board/src/style.css. The box below is built widget for
widget the way crates/concourse-board/src/board.rs builds it, and its words
are the ones crates/concourse-core/src/rows.rs prints, so the hero and the
box change together. dot-files' desktop tour runs the part above the panel
mark to show the clipboard in its own hero.

Pure CSS animation inside the SVG, so GitHub plays it in an <img>. With
reduced motion it is a still of the box with three letters typed.

    python3 docs/assets/hero.py
"""

import os
import sys
from dataclasses import dataclass, replace
from pathlib import Path

sys.dont_write_bytecode = True  # leave no __pycache__ in dot-files
if "herokit" not in sys.modules:  # dot-files' build.py has it loaded already
    sys.path[:0] = [p for p in [os.environ.get("HEROKIT") or os.path.expanduser("~/Sites/herokit"), os.path.join(os.environ.get("DOT_FILES", os.path.expanduser("~/Sites/dot-files")), "docs/bar")] if os.path.isdir(p)]
import herokit as kit  # noqa: E402
from herokit.ui import Widget  # noqa: E402

APP = Path(__file__).resolve().parents[2]

# ---------------------------------------------------------------- the box
# crates/concourse-board, widget for widget. The look is bar-anchor's with
# Concourse's own stylesheet on top, as the board loads it.

LOOK = kit.Look(app_css=APP / "crates/concourse-board/src/style.css")
DRAWER_W = 640  # board.width, as config.rs ships it
# query.rs: what the empty entry says in each mode.
PLACEHOLDER = {"": "Apps, tasks, binds, repos, = math, : clipboard, / files", "CLIPBOARD": "Clipboard history"}
RETURN = "\u23ce"


class Entry(kit.Box):
    """The query line: a gtk::Entry with the focus, its text, and the caret
    after it (or the placeholder while it is empty)."""
    node = "entry"

    def __init__(self, text: str, placeholder: str, **kw):
        line = kit.Label(text, valign="center") if text else \
            kit.Label([(placeholder, "dim", None)], valign="center", ellipsize=True)
        super().__init__("h", [line], 0, ["search", ":focus-within"], hexpand=True, **kw)
        self.typed = text

    def draw_content(self, ctx, path, x, y, w, h):
        super().draw_content(ctx, path, x, y, w, h)
        kids = self.shown()
        cx = x + (kids[0].nat_w(ctx, path) + 1 if self.typed else -1)
        ctx.out.append(f'<rect x="{cx:.1f}" y="{y + h / 2 - 10:.1f}" width="1.5" height="20" '
                       f'{ctx.look.token("accent").paint()}/>')


class Shot(Widget):
    """A copied image's thumbnail: a small made-up page, covering 32x32."""
    node = "picture"

    def __init__(self):
        super().__init__(size=(32, 32), valign="center")

    def draw_content(self, ctx, path, x, y, w, h):
        for rx, ry, rw, rh, c in ((0, 0, 32, 32, "#2e3440"), (0, 0, 32, 7, "#3b4252"), (3, 11, 12, 3, "#88c0d0"),
                                  (3, 17, 26, 2, "#4c566a"), (3, 21, 20, 2, "#4c566a"), (3, 25, 23, 2, "#4c566a")):
            ctx.out.append(f'<rect x="{x + rx:.1f}" y="{y + ry:.1f}" width="{rw}" height="{rh}" '
                           f'rx="{6 if rw == 32 and rh == 32 else 1}" fill="{c}"/>')


@dataclass(frozen=True)
class Row:
    """A row, as rows.rs builds an Item."""
    title: str
    sub: str
    icon: str  # the tile's text, "shot" for an image, or an app's glyph
    tone: str  # the tile text's tone, or the app's own color
    tag: str
    hints: tuple = ()  # its first three actions, (key, label)
    lamp: str = ""
    section: str = ""


def icon(r: Row):
    """Board::icon: an app's icon bare, anything else a bordered tile."""
    if r.icon == "shot":
        return kit.HBox([Shot()], 0, "icon", valign="center")
    if r.tone.startswith("#"):  # an app: its icon, 26 px, from the bar's glyphs
        glyph = kit.Label([(r.icon, r.tone, None)], "glyph", xalign=0.5, hexpand=True, valign="center")
        return kit.HBox([glyph], 0, ["icon", "big"], valign="center")
    big = len(r.icon) <= 2 and any(ord(c) > 0x2000 for c in r.icon)
    glyph = kit.Label(r.icon, ["glyph", r.tone], xalign=0.5, hexpand=True, valign="center")
    return kit.HBox([glyph], 0, ["icon", "plain"] + (["big"] if big else []), valign="center")


def row(r: Row, k: int, selected: bool):
    """Board::row: the icon, the title over its line, the lamp and the tag."""
    words = [kit.Label(r.title, "name", ellipsize=True)] + ([kit.Label(r.sub, "sub", ellipsize=True)] if r.sub else [])
    parts = [icon(r), kit.VBox(words, 1, hexpand=True, valign="center")]
    if r.lamp:
        parts.append(kit.Label("\u25cf", ["lamp", r.lamp], valign="center"))
    parts.append(kit.Label(r.tag.upper(), "tag", valign="center"))
    return kit.HBox(parts, 10, ["row", "item"] + (["selected"] if selected else []), spot=f"row:{k}")


def card(head: str, title: str, sub: str, tone: str):
    """Board::render_cards: one tile over the empty box."""
    return kit.VBox([kit.Label(head, "section"), kit.Label(title, "name", ellipsize=True),
                     kit.Label(sub, "sub", ellipsize=True)], 2, ["tile", tone])


# rows.rs, by source: each row's actions in the footer's order.
YARD = ((RETURN, "run"), (f"Ctrl {RETURN}", "log"), ("Ctrl A", "ack"))
REPO = ((RETURN, "terminal here"), (f"Ctrl {RETURN}", "editor"), (f"Shift {RETURN}", "folder"))
CARD = ((RETURN, "open the board"), (f"Ctrl {RETURN}", "show"))
WINDOW = ((RETURN, "focus"), (f"Shift {RETURN}", "bring here"), ("Ctrl W", "close"))
FILE = ((RETURN, "open"), (f"Ctrl {RETURN}", "terminal there"), (f"Shift {RETURN}", "copy the path"))
APPS = ((RETURN, "open"),)
CLIP = ((RETURN, "paste"), (f"Ctrl {RETURN}", "copy only"), ("Ctrl P", "pin"))

TESTS = Row("ledger: tests", "Failed 4 min ago: rounding::half_up", "Y", "caution", "yard", YARD, "stop")
LEDGER = Row("ledger", "~/Sites/ledger \u00b7 main \u00b7 2 yard tasks \u00b7 3 open in Waybill", "\u2302", "go", "repo",
             REPO, "stop")
EXPORT = Row("Round the ledger export to cents", "Waybill \u00b7 project:ledger \u00b7 ready", "Wb", "caution", "task",
             CARD, "go")
EDITOR = Row("~/Sites/ledger", "neovide \u00b7 here", "\ue62b", "#a3be8c", "window", WINDOW)
TOML = Row("ledger.toml", "~/Sites/ledger \u00b7 edited 2 h ago", "tom", "dim", "file", FILE)
WEB = Row("Search the web for \"led\"", "duckduckgo.com", "\u2315", "frost", "web", ((RETURN, "search"),))
SLACK = Row("Slack", "Slack Client for Linux", "\uf198", "#e01e5a", "app", APPS)
ALL = Row("All apps", "51 apps, A to Z", "\U000f003b", "frost", "app", ((RETURN, "browse"),))
LOCK = Row("Lock", "Lock the session now", "\u23fb", "frost", "power", ((RETURN, "Lock"),))


def recent(*rows: Row) -> tuple:
    return tuple(replace(r, section="RECENT") for r in rows)


@dataclass(frozen=True)
class Desk:
    """What the box shows: the mode's chip, what is typed, the cards, the
    rows and which one is selected."""
    rows: tuple
    typed: str = ""
    mode: str = ""
    cards: tuple = ()
    selected: int = 0


EMPTY = Desk((*recent(TESTS, SLACK, LEDGER), ALL), cards=(
    ("TIMETABLE", "Standup", "in 28 min \u00b7 F1 joins", "violet"),
    ("SWITCHYARD", "1 failed", "ledger: tests \u00b7 F2 board", "stop")))
FIRST = Desk((LEDGER, TESTS, LOCK, SLACK, EXPORT, replace(WEB, title="Search the web for \"l\"")), typed="l")
TYPED = Desk((TESTS, LEDGER, EXPORT, EDITOR, TOML, WEB), typed="led")
CLIPS = Desk((
    Row("cargo test -p ledger -- rounding::half_up", "From neovide \u00b7 1 min ago \u00b7 41 B", "Tx", "dim", "clip", CLIP),
    Row("Image, 960 \u00d7 540", "From google-chrome \u00b7 12 min ago \u00b7 84 KB", "shot", "", "clip", CLIP),
    Row("q8Fz2LmP0xR7tYv3Wn9KbC5d", "From kitty \u00b7 6 min ago \u00b7 24 B \u00b7 looks like a secret, forgotten soon",
        "Tx", "dim", "clip", CLIP),
    Row("Half up, then to cents. Ask Mara about the old rows", "From slack \u00b7 1 h 20 min ago \u00b7 52 B", "Tx", "dim", "clip",
        CLIP),
    Row("#88c0d0", "From kitty \u00b7 2 days ago \u00b7 7 B \u00b7 pinned", "Tx", "dim", "clip", CLIP),
), mode="CLIPBOARD")


def panel(d: Desk) -> kit.Drawn:
    chip = [kit.Label(d.mode, "chip", valign="center")] if d.mode else []
    body = [kit.HBox(chip + [Entry(d.typed, PLACEHOLDER[d.mode])], 8, "query")]
    if d.cards:
        body.append(kit.HBox([card(*c) for c in d.cards], 8, "cards", homogeneous=True))
    rows, section = [], ""
    for k, r in enumerate(d.rows):
        if r.section != section:
            section = r.section
            rows.append(kit.Label(section, ["section", "group"]))
        rows.append(row(r, k, k == d.selected))
    body.append(kit.VBox(rows, 2, "rows"))
    hints = d.rows[d.selected].hints
    tab = "files" if d.mode == "CLIPBOARD" else "power"
    body.append(kit.footer([*hints, *([("Alt ⏎", "actions")] if len(hints) > 1 else []), ("Tab", tab), ("Esc", "close")]))
    return kit.Panel(LOOK, "concourse", DRAWER_W, body, spacing=10).draw()


# Each look by name, for `preview.py --panel concourse typed` in dot-files.
PANELS = {"empty": lambda: panel(EMPTY), "first": lambda: panel(FIRST), "typed": lambda: panel(TYPED),
          "clips": lambda: panel(CLIPS)}


def draw_drawer(d: Desk):
    """One state of the box, for dot-files' tour: (svg, height, spots),
    spots as (x, y, w, h) in the box's own coordinates: row:<i>, top down."""
    p = panel(d)
    return p.svg, p.h, p.spots


def center(spot):
    x, y, w, h = spot
    return x + w / 2, y + h / 2


# ---- end of the panel ----
# dot-files' bar hero (docs/bar/apps.py) runs everything above this line
# to draw the panel in its own tour, so keep the panel's code above it and
# the story below it.

from svgkit import Svg, esc, shown, visible_points  # noqa: E402

BG, LINE = "#1d2024", "#41464e"
FG, DIM, GREEN, RED, FROST = "#c5c8c6", "#9ea6b2", "#a3be8c", "#ea858e", "#88c0d0"

T = 15.0  # loop seconds
SUPER_D, OPEN = 1.0, 1.1
KEY_1, KEY_2, KEY_3 = 2.7, 2.95, 3.2
ENTER = 5.4  # runs ledger: tests again
PAN = 5.6  # the camera drops to the bar
PASSED = 7.6
HOVER = 7.8  # the arrow slides the desk drawer out, where a quiet clipboard waits
CLICK_LAMP, CLIPS_OPEN = 8.6, 8.68
CLICK_CLIP = 11.0
PASTED = 11.25
RESET = 14.3  # the desk goes back to how the loop starts
STILL = 4.6  # reduced motion: three letters typed

ALT = (
    "A dark desktop under a floating Gantry bar of frosted pills, with Neovide and kitty side by side on ~/Sites/ledger and Switchyard's lamp "
    "red. Super+D opens Concourse in the middle of the screen: a search box, a card for Standup in 28 minutes, a red "
    "card that says 1 failed, ledger: tests, and recent rows. Typing led lists the failed Switchyard task, the ledger "
    "repo with its branch and open tasks, a Waybill task, the Neovide window and ledger.toml in one list, each tagged "
    "at the right, with a footer that says Enter runs it and Ctrl+Enter shows its log. Enter closes the box and runs "
    "the tests again: Switchyard's lamp turns amber, then green. The arrow in the bar slides out the quiet "
    "lamps, and a click on the clipboard among them opens the clipboard history out of it: a cargo test command, an image, a token marked as a secret to be forgotten soon, a "
    "line from Slack and a pinned color. A click on the command pastes it into kitty."
)

hero = kit.Hero(T, STILL, ALT, changes={
    # Nothing is playing, so Tannoy's pill is away and the view's left edge
    # falls on bare desk.
    "custom/tannoy": [(0.0, "stopped")],
    "custom/switchyard": [(0.0, "failed"), (ENTER + 0.4, "building"), (PASSED, "ok"), (RESET, "failed")],
    "group/desk-drawer": [(HOVER, "open"), (CLICK_CLIP, "closed")],
})
W, H = 1920, 1080
svg: Svg = hero.svg
# The box opens in the middle of the screen, so the camera starts there and
# then drops to the bar, its left edge on bare desk between the window's
# title and the lamps and its right between the clock and the tray.
VX = 720.0
LEFT, TOP = (W - 1200) / 2, 170
hero.view(kit.View(LEFT, TOP, 1200))
hero.view(kit.View(VX, H - 675, 1200), PAN)
hero.view(kit.View(LEFT, TOP, 1200), T - 0.7)  # back where the loop starts


def words(x, y, s, size=14, fill=FG, bold=False, anchor="start") -> str:
    """A <text> in the hero's embedded font (svgkit's Svg.text, as a string)."""
    s = shown(s)
    svg.chars["bold" if bold else "bar"].update(s)
    fam = "barb" if bold else "bar"
    return (f'<text x="{x:.1f}" y="{y:.1f}" font-family="{fam}" font-size="{size}" fill="{fill}" '
            f'text-anchor="{anchor}">{esc(s)}</text>')


def during(body: str, start: float, end: float, fade=0.1) -> str:
    vis = svg.keyframes("opacity", visible_points([(start, end)], fade=fade, loop=T))
    return f'<g class="a" style="animation-name:{vis}" opacity="{1 if start <= STILL < end else 0}">{body}</g>'


# Workspace 4: Neovide's file tree, and kitty on the failed run with a prompt
# the clip lands on.
KX, KY, KW, KH = VX + 24, 200, W - VX - 34, 810
NX = LEFT + 24
hero.window(NX, KY, KX - 12 - NX, KH, "Neovide")
tree = [("ledger/", FROST), ("  src/", FROST), ("    export.rs", DIM), ("    main.rs", DIM), ("    rounding.rs", FG),
        ("    rows.rs", DIM), ("  tests/", FROST), ("    totals.rs", DIM), ("  Cargo.toml", DIM), ("  ledger.toml", DIM)]
for i, (s, c) in enumerate(tree):
    svg.add(words(NX + 20 + (len(s) - len(s.lstrip())) * 8.4, KY + 68 + i * 26, s.strip(), 14, c))
hero.window(KX, KY, KW, KH, "kitty \u00b7 ~/Sites/ledger")
lines = [("$ yard log ledger-tests", DIM), ("running 48 tests", FG), ("test export::totals ... ok", GREEN),
         ("test rounding::half_even ... ok", GREEN), ("test rounding::half_up ... FAILED", RED), ("", FG),
         ("left: 10.04  right: 10.05", FG), ("test result: FAILED. 47 passed; 1 failed", RED)]
for i, (s, c) in enumerate(lines):
    if s:
        svg.add(words(KX + 20, KY + 260 + i * 24, s, 14, c))
PY = KY + 260 + 9 * 24
svg.add(during(words(KX + 20, PY, "yard: ledger: tests passed, 48 of 48", 14, GREEN), PASSED, RESET))
svg.add(words(KX + 20, PY + 32, "$", 14, DIM))
svg.add(during(words(KX + 36, PY + 32, "cargo test -p ledger -- rounding::half_up", 14, FG), PASTED, RESET))


def keys(s: str, w: float, start: float, end: float):
    """The keys being pressed, shown under the box."""
    x, y = 960 - w / 2, TOP + 675 - 62
    hero.over.append(during(f'<rect x="{x}" y="{y}" width="{w}" height="36" rx="9" fill="{BG}" fill-opacity=".92" '
                            f'stroke="{LINE}"/>' + words(960, y + 24, s, 15, FG, anchor="middle"), start, end))


keys("Super + D", 120, SUPER_D - 0.45, SUPER_D + 0.7)
keys("l e d", 84, KEY_1 - 0.05, KEY_3 + 0.7)
keys("Enter", 84, ENTER - 0.4, ENTER + 0.2)


def level(drawn: list) -> list:
    """The box keeps its place while the rows under it change, so each look
    hangs from the same top edge (herokit hangs them from the bottom)."""
    hmax = max(d.h for d in drawn)
    return [replace(d, svg=f'<g transform="translate(0 {d.h - hmax:.1f})">{d.svg}</g>') for d in drawn]


empty, first, typed = level([panel(EMPTY), panel(FIRST), panel(TYPED)])
box = hero.panel(None, [(0.0, empty), (KEY_1, first), (KEY_3, typed)], OPEN, ENTER + 0.05)
clips = panel(CLIPS)
drawer = hero.panel("custom/concourse", [(0.0, clips)], CLIPS_OPEN, CLICK_CLIP + 0.12)
hero.hover(HOVER, "custom/desk-handle")
hero.click(CLICK_LAMP, "custom/concourse")
hero.click(CLICK_CLIP, drawer.point("row:0", CLICK_CLIP))
hero.press(drawer, "row:0", CLICK_CLIP)
hero.rest = (1090.0, 590.0)

out = hero.render()
Path(__file__).with_name("hero.svg").write_text(out, encoding="utf-8")
print(f"wrote hero.svg ({len(out) // 1024} KB); box {DRAWER_W}x{typed.h:.0f}, clipboard {clips.h:.0f} at "
      f"({drawer.x:.0f}, {drawer.bottom - clips.h:.0f})")
