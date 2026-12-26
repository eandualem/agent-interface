#!/usr/bin/env python3
"""Shoot first run where Core lists one profile it doesn't serve. A local one
failed to start, or the only profile was joined here and is locked without Pro.
Show the latter in the workspace banner and Settings too. Each in the window's
size and the smallest window, where NAME-end is the end of the page.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 unserved.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run; Core is a stand-in. A word that
isn't found is printed as missing, and the run exits 1.
"""
import json, sys, tempfile
from datetime import datetime, timezone
from pathlib import Path

# The reason is the longest one known. First of all here, as first.py empties OUT of pictures when imported.
from first import H, NOT_SERVED, OUT, ROOT, THEME, W
from linux_smoke import prepare_profile_env, write_library
from window import open_window, window_manager

SMALLEST = (640, 420)
FAILED = dict(NOT_SERVED, home=True)
LOCKED = dict(state="inactive", profile_id=NOT_SERVED["profile_id"], display_name="Work", home=False, code="pro_required", reason=None)


def page(ui, name, word, details="Details"):
    """Save the page as `name`, and say whether it shows what it has to: `word` in
    the line, and at the end of the page Continue with terminals and any `details`. With
    "Hide" for `details`, the reason ends right above that. Try again isn't asked
    for: words on the main button are not read."""
    middle, foot = (ui.size[0] // 2, ui.size[1] // 2), ["terminals"]
    if details:
        foot.append(details)
    ui.still()
    ui.scroll(*middle, up=True, times=40)
    ui.shot(name)
    found = [ui.wait(word)]
    if ui.size == SMALLEST:
        ui.scroll(*middle, times=40)
        ui.shot(f"{name}-end")
    found += [ui.wait(one) for one in foot]
    if details == "Hide" and found[-1]:
        # The line itself ends higher, over the button.
        top = found[-1]["top"]
        found.append(ui.wait("knows", min_y=max(top - 80, 0), max_y=top))
    return all(found)


def failed(ui):
    found = [page(ui, "1-failed", "settings"), ui.click("Details"), page(ui, "2-failed-details", "settings", "Hide")]
    ui.resize(*SMALLEST)
    # Details is closed again from the end of the page.
    found += [page(ui, "3-failed-details-smallest", "settings", "Hide"), ui.click("Hide"), page(ui, "4-failed-smallest", "settings")]
    return all(found)


def locked(ui):
    # A joined profile offers Try again and Continue with terminals.
    found = page(ui, "5-locked", "locked", None)
    ui.resize(*SMALLEST)
    return page(ui, "6-locked-smallest", "locked", None) and found


def expired(ui):
    found = [ui.wait("ended", tries=60)]
    ui.shot("7-banner")
    ui.resize(*SMALLEST)
    ui.shot("8-banner-smallest")
    wide = (1710, 1076)  # Settings shows page names beside the icons.
    ui.resize(*wide)
    ui.key("ctrl+comma", settle=3)
    found += [ui.click("Profiles", tries=30), ui.wait("Work", tries=20)]
    ui.shot("9-profiles")
    ui.resize(*SMALLEST)
    ui.shot("10-profiles-smallest")
    ui.resize(*wide)
    found.append(ui.click("Work", tries=20))
    ui.resize(*SMALLEST)
    ui.shot("11-locked-detail-smallest")
    return all(found)


def draw_profile(draw, profile, *, first=True):
    """`draw` on a computer whose Core lists `profile` alone."""
    with tempfile.TemporaryDirectory(prefix="ai-unserved-") as d:
        root = Path(d)
        env, *_ = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
        library = None
        if first:
            settings = root / "config/agent-interface/settings.toml"
            settings.write_text(settings.read_text().replace("done = true\n", ""))
        else:
            library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
                dict(id="000000000001", name="Sample space", selected="", tabs=[])]))
            status = dict(plan="pro", state="expired", expires_at=datetime.now(timezone.utc).isoformat(),
                          main_profile=profile["profile_id"], limits=dict(profiles=1, machines=1, connections=False),
                          lapsed=dict(locked_profiles=1, stopped_machines=0, paused_connections=0))
            (root / "status").write_text(json.dumps(status))
        (root / "show").write_text(json.dumps(profile))
        (root / "list").write_text(json.dumps(dict(profiles=[profile])))
        (root / ".local/bin/agent-interface").write_text(f"""#!/bin/sh
case "$1 $2" in
  'profiles list') cat '{root}/list' ;;
  'profiles show') cat '{root}/show' ;;
  'pro status') [ -f '{root}/status' ] && cat '{root}/status' || exit 2 ;;
  *) exit 2 ;;
esac
""")
        # First run opens over the person's own library only, here this run's.
        with open_window(ROOT, env, library, OUT, (W, H), log=f"app-{draw.__name__}.txt") as ui:
            return (not first or bool(ui.wait("yet", tries=60))) and draw(ui)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="ai-unserved-wm-") as d:
        env, *_ = prepare_profile_env(Path(d))
        with window_manager(env, OUT):
            drawn = [draw_profile(failed, FAILED), draw_profile(locked, LOCKED), draw_profile(expired, LOCKED, first=False)]
            print("done")
    sys.exit(0 if all(drawn) else 1)
