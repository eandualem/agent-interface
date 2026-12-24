#!/usr/bin/env python3
"""Shoot first run on a computer without a profile: the question, the name of a
new one, and the page that joins one.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 first.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run. The service lists no profile, and
nothing is sent to it: the page is drawn without a join code.
"""
import sys, tempfile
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
from linux_smoke import prepare_profile_env
from window import open_window, window_manager

with tempfile.TemporaryDirectory(prefix="ai-first-run-") as d:
    root = Path(d)
    env, _, _ = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
    # A fresh computer that has seen the opening scene: Terms are accepted,
    # and Core lists nothing.
    settings = root / "config/agent-interface/settings.toml"
    settings.write_text(settings.read_text().replace("done = true\n", ""))
    core = root / ".local/bin/agent-interface"
    core.write_text('#!/bin/sh\n[ "$1 $2" = "profiles list" ] || exit 2\nprintf \'{"profiles":[]}\'\n')

    # Without --data-dir, as only the default library has first run.
    with window_manager(env, OUT), open_window(ROOT, env, None, OUT, SIZE) as ui:
        asked = ui.wait("another", tries=60)
        ui.shot("1-the-question")
        if asked:
            ui.key("Return", settle=4)
            ui.shot("2-a-new-profile")
            # Back, and with keys alone to the second answer.
            ui.key("Escape", settle=2)
            ui.key("Tab", "Tab")
            ui.shot("3-the-question-by-keys", rest=False)
            ui.key("Return")
            ui.wait("Folder")
            ui.shot("4-join-a-profile")
            # Further down, where the window is shorter than the page.
            ui.scroll(SIZE[0] // 2, SIZE[1] // 2)
            ui.shot("5-join-a-profile-below")
        print("done")
    sys.exit(0 if asked else 1)
