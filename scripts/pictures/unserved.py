#!/usr/bin/env python3
"""Shoot "Agents can't start yet" in a first run that has nothing saved, where Core
lists one profile of this computer that it doesn't serve: failed, with Core's reason
in the line, also with Details open, and locked, where Core gives none. Each in the
window's size and in the smallest window, where NAME-end is the end of the page.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 unserved.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run; Core is a stand-in. A word or a button
that isn't found is printed as missing, and the run exits 1.
"""
import json, sys, tempfile
from pathlib import Path

# The reason is the longest one known. First of all here, as first.py empties OUT of pictures when imported.
from first import H, NOT_SERVED, OUT, ROOT, THEME, W
from linux_smoke import prepare_profile_env
from window import open_window, window_manager

SMALLEST = (640, 420)
FAILED = dict(NOT_SERVED, home=True)
LOCKED = dict(state="inactive", profile_id=NOT_SERVED["profile_id"], display_name="Work", home=True, code="pro_required", reason=None)


def page(ui, name, word, details="Details"):
    """Save the page as `name`, and say whether it shows what it has to: `word` in
    the line, and both buttons and `details`, in the smallest window at its end if
    not before. With "Hide" for `details`, `word` stands under Try again too."""
    middle, buttons = (ui.size[0] // 2, ui.size[1] // 2), ["again", "terminals", details]
    ui.still()
    ui.scroll(*middle, up=True, times=40)
    ui.shot(name)
    found = [ui.wait(word)]
    if ui.size == SMALLEST:
        buttons = [button for button in buttons if not ui.find(button)]
        ui.scroll(*middle, times=40)
        ui.shot(f"{name}-end")
    found += [ui.wait(button) for button in buttons]
    if details == "Hide":
        again = ui.find("again")
        found.append(ui.wait(word, min_y=again["top"] + again["height"] if again else 0))
    return all(found)


def failed(ui):
    found = [page(ui, "1-failed", "settings"), ui.click("Details"), page(ui, "2-failed-details", "settings", "Hide")]
    ui.resize(*SMALLEST)
    # Details is closed again from the end of the page.
    found += [page(ui, "3-failed-details-smallest", "settings", "Hide"), ui.click("Hide"), page(ui, "4-failed-smallest", "settings")]
    return all(found)


def locked(ui):
    found = [page(ui, "5-locked", "locked")]
    ui.resize(*SMALLEST)
    return all([*found, page(ui, "6-locked-smallest", "locked")])


def first_run(draw, profile):
    """`draw` over a first run on a computer whose Core lists `profile` alone."""
    with tempfile.TemporaryDirectory(prefix="ai-unserved-") as d:
        root = Path(d)
        env, *_ = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
        settings = root / "config/agent-interface/settings.toml"
        settings.write_text(settings.read_text().replace("done = true\n", ""))
        (root / "show").write_text(json.dumps(profile))
        (root / "list").write_text(json.dumps(dict(profiles=[profile])))
        (root / ".local/bin/agent-interface").write_text(f"""#!/bin/sh
case "$1 $2" in
  'profiles list') cat '{root}/list' ;;
  'profiles show') cat '{root}/show' ;;
  *) exit 2 ;;
esac
""")
        # First run opens over the person's own library only, here this run's.
        with open_window(ROOT, env, None, OUT, (W, H), log=f"app-{draw.__name__}.txt") as ui:
            return bool(ui.wait("again", tries=60)) and draw(ui)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="ai-unserved-wm-") as d:
        env, *_ = prepare_profile_env(Path(d))
        with window_manager(env, OUT):
            drawn = [first_run(failed, FAILED), first_run(locked, LOCKED)]
            print("done")
    sys.exit(0 if all(drawn) else 1)
