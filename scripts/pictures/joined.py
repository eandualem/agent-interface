#!/usr/bin/env python3
"""Shoot the page after a join on a computer that can't sandbox an agent yet, in
first run and in Settings: three things missing with one command for all, that
command copied, the restart offered once nothing is missing, and that restart
under way, while Open waits.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 joined.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run; Core is a stand-in that takes any
join on, and nothing it names is ever run. No join code is drawn, only a made-up
word. In a low window each picture has a second one, NAME-end.
"""
import http.server, json, sys, tempfile
from pathlib import Path

# The guide's samples. First of all here, as first.py empties OUT of pictures when imported.
from first import CANNOT, H, NOTHING, OUT, READY, ROOT, THEME, THREE, W, step
from linux_smoke import DEFAULT_PROFILE, prepare_profile_env, send_json, start_unix_server, write_library
from window import open_window, window_manager

WIDE = (1710, 1076)


def joined(draw, first):
    """`draw` over the app of a computer without a profile in first run, or of one
    with a workspace, where a join is through and Core then lists its profile."""
    with tempfile.TemporaryDirectory(prefix="ai-joined-") as d:
        root = Path(d)
        env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
        answer = root / "sandbox.json"
        answers = lambda check: answer.write_text(json.dumps(check))
        answers(THREE)
        profile = dict(served, display_name="Team", home=False, socket=str(socket_path),
                       tmux_socket=str(root / "tmux/profile.sock"), credential_reference=dict(type="socket"))
        entry = json.dumps(dict(profile, state="serving"))
        (root / "show").write_text(entry)
        (root / "list").write_text(f'{{"profiles":[{entry}]}}')
        through = dict(schema_version=4, request_id="ID", seq=3, type="result", action="join_profile", status="completed",
                       code="joined", message="Joined.", completed_steps=["preflight"], retry="none",
                       data=dict(core_dir=str(root), service_state="running", health="healthy", profile=profile))
        (root / "through").write_text(json.dumps(through) + "\n")
        # The question about the sandbox is answered before the join is through.
        (root / ".local/bin/agent-interface").write_text(f"""#!/bin/sh
cd '{root}' || exit 2
case "$1 $2" in
  'profiles list') [ -f joined ] && cat list || printf '{{"profiles":[]}}' ;;
  'profiles show') cat show ;;
  'sandbox check') cat sandbox.json ;;
  # Longer than its pictures take, and less than the app waits for it.
  'service restart') exec sleep 100 ;;
  'setup --file')
    sleep 2; : > joined
    id=$(sed 's/.*"request_id":"\\([0-9a-f]*\\)".*/\\1/' "$3")
    sed "s/\\"ID\\"/\\"$id\\"/" through ;;
  *) exit 2 ;;
esac
""")
        replies = {"/health": dict(healthy=True, version="0.5.5", cannot_confine=CANNOT), "/api/profile": served}

        class Provider(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                path = self.path.partition("?")[0]
                if path == "/api/stream":
                    return send_json(self, 404, {})
                send_json(self, 200, replies.get(path, NOTHING))

            def log_message(self, *_):
                pass

        server = start_unix_server(socket_path, Provider)
        library = None
        if first:
            settings = root / "config/agent-interface/settings.toml"
            settings.write_text(settings.read_text().replace("done = true\n", ""))
        else:
            library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
                dict(id="000000000001", name="Sample space", selected="", tabs=[])]))
        try:
            with open_window(ROOT, env, library, OUT, (W, H) if first else WIDE, log=f"app-{draw.__name__}.txt") as ui:
                return draw(ui, answers)
        finally:
            server.shutdown()
            server.server_close()


def in_first_run(ui, answers):
    ui.wait("another", tries=60)
    ui.key("Tab", "Tab")
    ui.key("Return", settle=3)
    ui.command("xdotool", "type", "example")
    ui.key("Return", settle=5)
    # Copy lies below the edge of a low window.
    found = ui.wait("sandbox", tries=20)
    step(ui, "1-first-run-missing", "Copy")
    # Past Open to Copy, and on to Check again.
    ui.key("Tab", "Tab")
    ui.key("Return")
    step(ui, "2-first-run-copied", "Copied")
    answers(READY)
    ui.key("Tab")
    ui.key("Return", settle=4)
    step(ui, "3-first-run-restart", "Restart")
    found = ui.click("Restart") and found
    step(ui, "4-first-run-restarting", "Restarting")
    return found


def in_settings(ui, answers):
    def shot(name, word):
        ui.resize(W, H)
        step(ui, name, word)
        ui.resize(*WIDE)

    ui.key("ctrl+comma", settle=3)
    there = ui.click("Profiles", tries=30) and ui.click("Join", tries=20) and ui.wait("Folder", tries=20)
    ui.command("xdotool", "type", "example")
    ui.key("Return", settle=5)
    found = there and ui.wait("Copy", tries=20)
    shot("5-settings-missing", "Copy")
    ui.click("Copy")
    shot("6-settings-copied", "Copied")
    answers(READY)
    # Below the edge of Settings, with three things missing.
    ui.scroll(WIDE[0] // 2, WIDE[1] // 2, times=40)
    found = ui.click("again", last=True, settle=4) and found
    shot("7-settings-restart", "Restart")
    found = ui.click("Restart") and found
    shot("8-settings-restarting", "Restarting")
    return found


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="ai-joined-wm-") as d:
        env, *_ = prepare_profile_env(Path(d))
        with window_manager(env, OUT):
            drawn = [joined(in_first_run, True), joined(in_settings, False)]
            print("done")
    sys.exit(0 if all(drawn) else 1)
