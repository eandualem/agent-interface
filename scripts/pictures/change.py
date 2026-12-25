#!/usr/bin/env python3
"""Does an open view keep a colour of the theme before, after a change of theme?

draw.sh draws the view in one run for each theme of THEMES, which starts in it and
changes to the next, the last to the first:

    python3 change.py ROOT OUT VIEW THEME WIDTH HEIGHT

The script that has the view opens it and calls `over_a_change`. Then each theme
as one run started in it is compared with the same theme as another run came to it:

    python3 change.py --compare OUT VIEW WIDTHxHEIGHT THEME...

What moves without a change is left out, and only there. Exits 1 when a place
differs, a picture is missing or too much was left out to tell.
"""
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tomllib

# The script beside this one that opens each view.
VIEWS = dict(library="library.py", document="library.py", terminal="terminal.py", code="code.py", panel="shell.py")
# The themes it can change, by the last word under their cards in Settings.
NAMES = {"dark": "Dark", "nord": "Nord", "light": "Light", "catppuccin-latte": "Latte"}
RING = os.environ.get("THEMES", "dark light").split()
# A run's pictures: its theme chosen twice over itself, then the next one.
PICTURES = ("before-1", "before-2", "after")
SQUARE = 8  # Pictures are compared in squares of this many points a side.
APART = 2  # How far apart, of 255, a colour may be and count as the same.
MOST_LEFT_OUT = 0.02  # A larger part of the view could hide a colour that stayed.
LEAST_GROUND = 0.1  # The part of the window a theme's own ground covers at least.
ASSETS = Path(__file__).resolve().parents[2] / "crates/app/assets"
TOKENS = tomllib.loads((ASSETS / "design/tokens.toml").read_text())


def over_a_change(ui, root, theme):
    """Draw the view open in `ui`, started in `theme`, before and after a change
    to the next. Returns what went wrong, or None with all of PICTURES drawn."""
    following = RING[(RING.index(theme) + 1) % len(RING)]
    for picture, chosen in zip(PICTURES, (theme, theme, following)):
        wrong = choose(ui, TOKENS["size"], root / "config/agent-interface/settings.toml", chosen)
        if not wrong and not ui.poll(lambda: covers(ui, surface(chosen)) >= LEAST_GROUND, 30):
            wrong = f"{chosen} is saved, but not on the screen"
        if wrong:
            ui.shot("wrong", rest=False)
            return f"{picture}: {wrong}"
        ui.hover_at(5, 5)
        ui.still()
        ui.shot(picture, rest=False)
    return None


def choose(ui, size, settings, theme):
    """Click `theme`'s card in Settings, also when it is the one in use, and close
    Settings. Returns what went wrong."""
    left = int(ui.size[0] - size["settings_width"]) // 2
    page = left + int(size["settings_nav"])
    pages = dict(min_x=left, max_x=page)
    cards = dict(min_x=page, max_x=left + int(size["settings_width"]), min_y=120)

    def written():
        # Every choice saves, as a new file in the old one's place.
        file = settings.stat()
        return file.st_ino, file.st_mtime_ns

    before = written()
    ui.key("ctrl+comma")
    card = ui.poll(lambda: find_card(ui, NAMES[theme], cards), 30)
    # Escape is for Settings alone: without it, it would close the document.
    if not card or not ui.wait("Appearance", **pages):
        return f"Settings, or {NAMES[theme]} in it, was not found"
    ui.click_on(card)
    if not ui.poll(lambda: written() != before, 20):
        return f"not changed: the click on {NAMES[theme]} missed"
    saved = tomllib.loads(settings.read_text())["theme"]
    if saved != theme:
        return f"not changed: the click on {NAMES[theme]} chose {saved}"
    ui.key("Escape")
    if not ui.poll(lambda: not ui.find("Appearance", **pages), 30):
        return "Settings did not close"
    return None


def find_card(ui, name, cards):
    """The name under a built-in theme's card, the first of its kind: "One Dark"
    may stand in the same row, and the chosen one has a tick before it."""
    from window import READINGS

    # The third reads a name just under a card that stands out from the page.
    words = [word for reading in (*READINGS, (4, 4)) for word in ui.words(**cards, reading=reading)
             if word["text"].endswith(name) and len(word["text"]) < len(name) + 3]
    top = min((word["top"] for word in words), default=0)
    return min((word for word in words if word["top"] < top + 10), key=lambda word: word["left"], default=None)


def surface(theme):
    """A theme's own ground of a pane."""
    bundled = ASSETS / f"themes/{theme}.json"
    colours = json.loads(bundled.read_text())["color"] if bundled.is_file() else TOKENS["color"][theme]
    return bytes.fromhex(colours["surface"].lstrip("#"))


def covers(ui, colour):
    """The part of the window that has just this colour, from every seventh point."""
    current = ui.out / "current.png"
    ui.grab(current)
    _, _, points = pixels(current)
    seen = [points[at:at + 3] for at in range(0, len(points), 3 * 7)]
    return sum(max(abs(a - b) for a, b in zip(point, colour)) <= 1 for point in seen) / len(seen)


def pixels(path):
    """A picture's width, height and points, three bytes each."""
    width, height = struct.unpack(">II", path.read_bytes()[16:24])
    points = subprocess.run(["convert", str(path), "-alpha", "off", "-depth", "8", "rgb:-"],
                            check=True, capture_output=True).stdout
    assert len(points) == width * height * 3, f"{path}: {len(points)} bytes"
    return width, height, points


def differing(one, other):
    """The squares, as (column, row), where two pictures of one size differ."""
    (width, height, a), (_, _, b) = one, other
    found = set()
    for y in range(height):
        line = y * width * 3
        if a[line:line + width * 3] == b[line:line + width * 3]:
            continue
        for x in range(0, width, SQUARE):
            square = x // SQUARE, y // SQUARE
            part = slice(line + x * 3, line + min(x + SQUARE, width) * 3)
            if square not in found and a[part] != b[part] and any(abs(p - q) > APART for p, q in zip(a[part], b[part])):
                found.add(square)
    return found


def around(squares):
    """These squares and those that touch them."""
    return {(column + x, row + y) for column, row in squares for x in (-1, 0, 1) for y in (-1, 0, 1)}


def places(squares, width, height):
    """Squares that touch as one place each: (left, top, width, height) in points."""
    left, found = set(squares), []
    while left:
        place = grown = {left.pop()}
        while grown := around(grown) & left:
            left -= grown
            place = place | grown
        columns, rows = zip(*place)
        x, y = min(columns) * SQUARE, min(rows) * SQUARE
        found.append((x, y, min((max(columns) + 1) * SQUARE, width) - x, min((max(rows) + 1) * SQUARE, height) - y))
    return sorted(found, key=lambda place: (place[1], place[0]))


def listed(found):
    for x, y, width, height in found[:40]:
        print(f"  {x},{y} {width}x{height}")
    if len(found) > 40:
        print(f"  and {len(found) - 40} more")


def compare(out, view, size, themes):
    """Whether the view looks the same in each theme however it came to it."""
    name = f"change:{view} {size}"
    if len(set(themes)) < 2:
        print(f"{name}: nothing to compare without a second theme")
        return False
    paths = {(theme, picture): out / f"change-{view}-{theme}-{size}" / f"{picture}.png"
             for theme in themes for picture in PICTURES}
    if absent := [str(path.relative_to(out)) for path in paths.values() if not path.is_file()]:
        print(f"{name}: not drawn: {', '.join(absent)}")
        return False
    drawn = {key: pixels(path) for key, path in paths.items()}
    if len(sizes := {picture[:2] for picture in drawn.values()}) > 1:
        print(f"{name}: pictures of different sizes: {sorted(sizes)}")
        return False
    width, height = sizes.pop()
    columns, rows = -(-width // SQUARE), -(-height // SQUARE)

    moves = {theme: differing(drawn[theme, "before-1"], drawn[theme, "before-2"]) for theme in themes}
    same = True

    beside = out / f"change-{view}-{size}"
    beside.mkdir(exist_ok=True)
    for other, theme in zip([themes[-1], *themes], themes):
        # Not the squares beside them: a colour that stayed there must be seen.
        left_out = moves[other] | moves[theme]
        share = len(left_out) / (columns * rows)
        print(f"{name}: {theme} after {other}: {share:.2%} left out, which moves without a change")
        listed(places(left_out, width, height))
        if share > MOST_LEFT_OUT:
            print(f"  more than {MOST_LEFT_OUT:.0%}: a colour that stayed could be under it")
            same = False
        fresh, changed = (theme, "before-2"), (other, "after")
        found = places(differing(drawn[fresh], drawn[changed]) - left_out, width, height)
        frames = [part for x, y, w, h in found
                  for part in ("-draw", f"rectangle {x - 3},{y - 3} {x + w + 2},{y + h + 2}")]
        for kind, key, drawing in (("fresh", fresh, []), ("changed", changed, []), ("places", changed, frames)):
            subprocess.run(["convert", str(paths[key]), "-fill", "none", "-stroke", "red", "-strokewidth", "2",
                            *drawing, str(beside / f"{theme}-{kind}.png")], check=True)
        print(f"{name}: {theme} after {other}: " + (f"{len(found)} places differ from {theme} from the start" if found else "the same"))
        listed(found)
        same = same and not found
    return same


if __name__ == "__main__":
    if sys.argv[1] == "--compare":
        sys.exit(0 if compare(Path(sys.argv[2]), sys.argv[3], sys.argv[4], sys.argv[5:]) else 1)
    root, out, view, theme, *size = sys.argv[1:]
    if view not in VIEWS or theme not in RING or not NAMES.keys() >= set(RING):
        sys.exit(f"change draws {', '.join(VIEWS)}, in {', '.join(NAMES)}: not {view} from {theme} in {' '.join(RING)}")
    script = Path(__file__).with_name(VIEWS[view])
    os.execv(sys.executable, [sys.executable, "-B", str(script), root, out, f"change:{view}", theme, *size])
