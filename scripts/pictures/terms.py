#!/usr/bin/env python3
"""Shoot the Terms, the first screen on a new computer: as they open, and after an
Accept that can't be saved, in a folder with a long name that nobody may write in.
Then its two links as Tab reaches them, and whether Return opens their pages; in a
low window also at the largest interface size.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 terms.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run. In a low window each picture has a
second one, NAME-end, of the same screen scrolled to its end, and the refused
Accept a third, NAME-as-it-comes, where Return left the screen. Not for root, who can
write in any folder.
"""
import sys, tempfile
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
if len(sys.argv) < 4 or sys.argv[3] != "-":
    sys.exit(__doc__)
ROOT, OUT = Path(sys.argv[1]), Path(sys.argv[2])
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()
from linux_smoke import prepare_profile_env
from window import open_window, window_manager


def step(ui, name, word):
    """Save the screen as `name`, and its end apart where the window is too low for all
    of it. `word` is near the end of what the picture is for."""
    ui.still()
    if H < 800:
        ui.scroll(W // 2, H // 2, up=True, times=40)
        ui.shot(name)
        ui.scroll(W // 2, H // 2, times=40)
        name += "-end"
    ui.wait(word)
    ui.shot(name)


def links(env, opened, log, size):
    """Go to each link with Tab, save it with its ring, and open its page with Return."""
    with window_manager(env, OUT), open_window(ROOT, env, None, OUT, (W, H), log=log) as ui:
        ui.wait("Agent", tries=90)
        ui.still()
        ui.key("Tab")
        for name, page in (("3-terms-link", "/terms/"), ("4-privacy-link", "/privacy/")):
            ui.key("Tab")
            ui.still()
            # The ring goes as the pointer moves.
            ui.shot(name + size, rest=False)
            opened.write_text("")
            ui.key("Return")
            pages = opened.read_text().split()
            print("opened" if len(pages) == 1 and pages[0].endswith(page) else "missing", page, pages)


with tempfile.TemporaryDirectory(prefix="ai-terms-") as d:
    root = Path(d)
    env, *_ = prepare_profile_env(root)
    config = root / ("FolderWithALongNameAndNoSpace" * 4)
    settings = config / "agent-interface"
    settings.mkdir(parents=True)
    # No first run yet, and no terms accepted.
    (settings / "settings.toml").write_text(f'theme = "{THEME}"\n')
    env["XDG_CONFIG_HOME"] = str(config)
    # A page opens nowhere, but is noted.
    opener, opened = root / ".local/bin/xdg-open", root / "opened"
    opener.write_text(f"#!/bin/sh\necho \"$1\" >> '{opened}'\n")
    opener.chmod(0o755)
    with window_manager(env, OUT), open_window(ROOT, env, None, OUT, (W, H)) as ui:
        ui.wait("preview", tries=90)
        step(ui, "1-terms", "agree")
        settings.chmod(0o500)
        try:
            if H < 800:
                ui.scroll(W // 2, H // 2, up=True, times=40)
            ui.key("Return")
            if H < 800:
                ui.still()
                ui.shot("2-not-saved-as-it-comes")
            step(ui, "2-not-saved", "denied")
        finally:
            settings.chmod(0o700)
    links(env, opened, "app-links.txt", "")
    if H < 800:
        with (settings / "settings.toml").open("a") as file:
            file.write("interface_size = 200\n")
        links(env, opened, "app-largest.txt", "-largest")
    print("done")
