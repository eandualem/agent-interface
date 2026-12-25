#!/usr/bin/env python3
"""Shoot New workspace where Agent Interface Core doesn't run: what it says and its
two buttons, the same with a name typed, and the page that Set up Agent Interface
Core opens.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 stopped.py ROOT OUT - [THEME] [WIDTH HEIGHT]
For a check alone; it never lands. HOME, XDG and tmux are private to this run. Core
is a stand-in that exits with 3 whatever it is asked, as the real one does for its
profiles where no service answers. A word that is missing, or there too early, or a
picture that is the same as one before it, ends it with exit 1.
"""
import sys, tempfile, time
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
if len(sys.argv) < 4 or sys.argv[3] != "-":
    sys.exit(__doc__)
ROOT, OUT = Path(sys.argv[1]), Path(sys.argv[2])
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
SIZE = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()
from linux_smoke import prepare_profile_env, write_library
from window import open_window, window_manager

with tempfile.TemporaryDirectory(prefix="ai-stopped-") as d:
    root = Path(d)
    env, _, _ = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
    (root / ".local/bin/agent-interface").write_text("#!/bin/sh\nexit 3\n")
    library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Sample space", selected="", tabs=[])]))

    with window_manager(env, OUT), open_window(ROOT, env, library, OUT, SIZE) as ui:
        shots = []

        def need(word, **part):
            """`word`, there; without it nothing after it is worth a picture."""
            found = ui.wait(word, tries=60, **part)
            return found or sys.exit(f"NOT SEEN: {word}")

        def not_yet(*words):
            """None of `words` is there, so that one seen later is what came."""
            for word in words:
                if ui.find(word):
                    sys.exit(f"THERE TOO EARLY: {word}")

        def shoot(name):
            ui.shot(name)
            shots.append((OUT / f"{name}.png").read_bytes())
            if shots[-1] in shots[:-1]:
                sys.exit(f"THE SAME as one before it: {name}")

        need("Sample")
        ui.still()
        not_yet("running", "Check", "Garden", "Join")
        ui.key("ctrl+shift+n")
        said = need("running")
        # The popover alone, from its name field to its buttons.
        x, y = ui.middle(said)
        popover = dict(min_x=max(0, x - 340), max_x=min(SIZE[0], x + 340), min_y=max(0, y - 130), max_y=min(SIZE[1], y + 130))
        buttons = dict(popover, min_y=y + 8)

        def both_buttons():
            for word in ("Set", "Interface", "Core", "Check", "again"):
                need(word, **buttons)

        both_buttons()
        shoot("1-new-workspace")
        # The name has the keys as the popover opens.
        ui.command("xdotool", "type", "Garden")
        need("Garden", **popover)
        need("running", **popover)
        both_buttons()
        shoot("2-name-typed")
        ui.click("Set", **buttons)
        need("Join")
        time.sleep(2)
        need("Skip")
        shoot("3-set-up")
        print("done")
