#!/usr/bin/env python3
"""Shoot Settings' Join page on a machine whose one profile nobody used: an open
terminal in the way, the offer to remove it, the second question, Core's refusal,
the removal under way and its end.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 unused.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run, and every name and path is made up.
The machine's service is a stand-in on Core's own socket: it lists the
terminal until that picture is taken, refuses the first removal, and answers the
second once that picture is taken. The window is wide while the script reads and
clicks, and has the size asked for in the pictures.
"""
import http.server, sys, tempfile, threading
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
if len(sys.argv) < 4 or sys.argv[3] != "-":
    sys.exit(__doc__)
ROOT, OUT = Path(sys.argv[1]), Path(sys.argv[2])
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
SIZE = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
WIDE = (1710, 1076)
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()
from linux_smoke import (DEFAULT_INSTANCE, DEFAULT_MACHINE, DEFAULT_PROFILE, prepare_profile_env, send_json,
                         start_unix_server, write_library)
from window import open_window, window_manager

UNUSED = dict(
    state="serving", protocol_version=2, core_version="0.5.6", profile_id=DEFAULT_PROFILE, display_name="Work",
    instance_id=DEFAULT_INSTANCE, machine=dict(id=DEFAULT_MACHINE, name="laptop"), home=True,
    socket="/srv/example/api.sock", tmux_socket="/srv/example/tmux.sock", credential_reference=dict(type="socket"),
    accounts="machine_user", unused=True, signed_in=["claude", "codex"])
FOUND = ["it has an agent, or had one", "something waits in it, such as an open join code"]
REFUSED = dict(detail=dict(code="conflict", message="the profile is kept",
                           found=[dict(code="other", message=said) for said in FOUND]))
REMOVED = dict(profile_id=DEFAULT_PROFILE, set_aside=f"/srv/example/set-aside/{DEFAULT_PROFILE}-removed")
HELD = {field: value for field, value in UNUSED.items() if field not in ("unused", "signed_in")}
HELD["unused_but_for"] = ["terminal"]
closed, drawn, removals = threading.Event(), threading.Event(), []


class Service(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        listed = self.path == "/api/profiles"
        send_json(self, 200 if listed else 404, dict(profiles=[UNUSED if closed.is_set() else HELD]) if listed else {})

    def do_DELETE(self):
        removals.append(self.path)
        if len(removals) == 1:
            return send_json(self, 409, REFUSED)
        # Under way until its picture is taken.
        drawn.wait(120)
        send_json(self, 200, REMOVED)

    def log_message(self, *_):
        pass


def main():
    with tempfile.TemporaryDirectory(prefix="ai-unused-") as d:
        root = Path(d)
        env, _, _ = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
        core = root / "data/agent-interface-core"
        core.mkdir(mode=0o700, parents=True)
        server = start_unix_server(core / "service.sock", Service)
        library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
            dict(id="000000000001", name="Sample space", selected="", tabs=[])]))
        try:
            with window_manager(env, OUT), open_window(ROOT, env, library, OUT, WIDE) as ui:
                def shot(name, down=0):
                    ui.resize(*SIZE)
                    if down and SIZE != WIDE:
                        ui.scroll(SIZE[0] // 2, SIZE[1] - 60, times=down)
                    ui.shot(name)
                    ui.resize(*WIDE)

                ui.key("ctrl+comma", settle=3)
                there = ui.click("Profiles", tries=30) and ui.click("Join", tries=20) and ui.wait("again", tries=20)
                shot("0-a-terminal-open")
                closed.set()
                there = there and ui.click("again") and ui.wait("instead", tries=20)
                shot("1-the-offer")
                if there and ui.click("instead"):
                    ui.wait("Keep")
                    shot("2-the-second-question")
                    # The title above says Remove too: the button is the last.
                    ui.click("Remove", last=True, settle=3)
                    # Down at the buttons, as after a press there.
                    shot("3-refused", down=3)
                    ui.click("Remove", last=True, settle=3)
                    shot("4-removing")
                    drawn.set()
                    ui.wait("removed")
                    shot("5-removed")
                print("done")
                return bool(there) and len(removals) == 2
        finally:
            drawn.set()
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    sys.exit(0 if main() else 1)
