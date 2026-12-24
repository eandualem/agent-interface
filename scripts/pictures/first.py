#!/usr/bin/env python3
"""Shoot first run on a computer without a profile: the question, the name of a
new one, the page that joins one, and a join that isn't through yet.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 first.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run. The service is a stand-in: it lists
no profile and takes no join on. No join code is drawn, only a made-up word.
"""
import json, sys, tempfile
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
    # A join is not taken on yet, as while its service starts.
    not_yet = dict(schema_version=4, request_id="ID", seq=2, type="result", action="ACTION", status="action_required",
                   code="service_unavailable", message="The service is still starting.", data={},
                   completed_steps=["preflight"], retry="same_request")
    (root / "not-yet.json").write_text(json.dumps(not_yet) + "\n")
    core.write_text(f"""#!/bin/sh
case "$1 $2" in
  'profiles list') printf '{{"profiles":[]}}' ;;
  'setup --file')
    id=$(sed 's/.*"request_id":"\\([0-9a-f]*\\)".*/\\1/' "$3")
    action=$(sed 's/.*"action":"\\([a-z_]*\\)".*/\\1/' "$3")
    sed "s/\\"ID\\"/\\"$id\\"/; s/ACTION/$action/" '{root}/not-yet.json'
    exit 3 ;;
  *) exit 2 ;;
esac
""")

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
            # A made-up word, which no join code looks like.
            ui.command("xdotool", "type", "example")
            ui.key("Return", settle=3)
            ui.shot("6-not-through-yet")
            # Past Try again to Cancel, which gets no answer either.
            ui.key("Tab", "Tab")
            ui.key("Return", settle=3)
            ui.shot("7-not-cancelled-yet")
        print("done")
    sys.exit(0 if asked else 1)
