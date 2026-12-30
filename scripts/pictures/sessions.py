#!/usr/bin/env python3
"""New pane and Attach session when Core goes away, returns, then answers
for another machine. Run with scripts/pictures/draw.sh OUT sessions.
At 640x420, sessions:narrow shows the narrowest panel and unfolds Fleet by hand.
sessions:stopped shows the workspace after this computer's service stops.
sessions:cold opens the same workspace with the service already stopped.
sessions:rail has only the New pane notice to start it from.
"""
import http.server, sys, tempfile
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
from linux_smoke import prepare_profile_env, run_command, send_json, start_unix_server, wait_for, write_library
from window import open_window, window_manager

ROOT, OUT = Path(sys.argv[1]), Path(sys.argv[2])
NARROW = sys.argv[3] == "narrow"
STOPPED = sys.argv[3] == "stopped"
COLD = sys.argv[3] == "cold"
RAIL = sys.argv[3] == "rail"
THEME, W, H = sys.argv[4], int(sys.argv[5]), int(sys.argv[6])
PANEL = 140 if NARROW else 220 if STOPPED and W == 640 else 270
PANE = dict(min_x=64 if RAIL else PANEL)


def narrow(ui):
    ui.shot("1-narrow-panel")
    # Drag the panel back to its usual width before opening Attach session.
    move = ("mousemove", "--window", ui.id)
    y = str(H // 2)
    ui.command("xdotool", *move, "140", y, "mousedown", "1", *move, "205", y, "sleep", "0.5",
               *move, "270", y, "sleep", "0.5", "mouseup", "1")
    ui.key("ctrl+shift+a")
    row = dict(min_x=270, min_y=H - 40)
    if not ui.wait("Attach", **row):
        sys.exit("missing Attach session")
    ui.shot("2-folded")
    plans = ui.click("Fleet", **row) and ui.wait("Plans", **row)
    ui.shot("3-unfolded")
    if not plans:
        sys.exit("missing unfolded Fleet")
    x, y = ui.middle(plans)
    ui.command("xdotool", *move, str(x), str(y), "click", "--repeat", "8", "--delay", "60", "7")
    scrolled = ui.wait("Usage", **row)
    ui.shot("4-scrolled")
    # The edit control stays 8 + 4 + half its width from the window's right.
    ui.click_at(W - 25, H - 23)
    editing = ui.wait("Done", **row)
    ui.shot("5-editing")
    if not scrolled or not editing:
        sys.exit("missing Usage after scrolling or Done after pressing edit")


def new_pane(ui, name, word):
    # The message follows the last choice, below the fold in a short pane.
    def shown():
        if found := ui.find(word, **PANE):
            return found
        ui.scroll((W + 270) // 2, H // 2)

    pane = ui.poll(shown, 40)
    ui.shot(name + "-pane")
    return pane


def choosers(ui, name, word):
    pane = new_pane(ui, name, word)
    ui.key("ctrl+shift+a")
    attach = ui.wait("Attach", tries=30, **PANE) and ui.wait(word, tries=30, **PANE)
    ui.shot(name + "-attach")
    if not pane or not attach:
        sys.exit(f"missing {word} in a chooser")


with tempfile.TemporaryDirectory(prefix="ai-sessions-") as d:
    root = Path(d)
    panel = f"sidebar_width = {PANEL}\n" if NARROW or STOPPED else ""
    if RAIL:
        panel = "sidebar_collapsed = true\n"
    env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n{panel}')
    if STOPPED or COLD or RAIL:
        served["home"] = True
        (root / "data/agent-interface-core").mkdir(mode=0o700, parents=True)
        # The command is still installed, but once the socket goes away it
        # can no longer list or show the profiles this service was running.
        cli = root / ".local/bin/agent-interface"
        cli.rename(cli.with_name("running"))
        cli.write_text(r"""#!/bin/sh
if [ "$1" = --version ]; then echo 'agent-interface 0.5.9'; exit 0; fi
if [ "$*" = "upgrade --machine --status --json" ]; then
    if [ -f "$HOME/updating" ]; then
        echo '{"upgrade":{"id":"example","phase":"verifying","from_version":"0.5.9","to_version":"0.5.10"}}'
        touch "$HOME/blocked"
    else
        echo '{"upgrade":null}'
        touch "$HOME/checked"
    fi
    exit 0
fi
if [ "$1 $2" = "setup --file" ]; then
    touch "$HOME/starting"
    left=30
    while [ ! -f "$HOME/refuse" ] && [ "$left" -gt 0 ]; do sleep 1; left=$((left - 1)); done
    id=$(sed 's/.*"request_id":"\([0-9a-f]*\)".*/\1/' "$3")
    printf '{"schema_version":4,"request_id":"%s","seq":3,"type":"result","action":"start_service","status":"action_required","code":"service_unavailable","message":"The service did not respond in time.","data":{},"completed_steps":["preflight"],"retry":"same_request"}\n' "$id"
    touch "$HOME/refused"
    exit 3
fi
if [ -S "$HOME/away.sock" ]; then exit 3; fi
exec "$HOME/.local/bin/running" "$@"
""")
        cli.chmod(0o755)

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.partition("?")[0]
            if path == "/health":
                return send_json(self, 200, dict(status="ok", version="0.5.9"))
            if path == "/api/stream" or path.startswith("/api/conversations"):
                return send_json(self, 404, {})
            send_json(self, 200, served if path == "/api/profile" else dict(items=[], has_more=False, total=0))

        def log_message(self, *_):
            pass

    leaf = dict(id="000000000003", agent=None, empty=True)
    library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002",
             tabs=[dict(id="000000000002", name="Release", focus=leaf["id"], tree=leaf)])]))
    tmux = ("tmux", "-S", str(root / "tmux/profile.sock"), "-f", "/dev/null")
    server = start_unix_server(socket_path, Provider)
    try:
        run_command(env, *tmux, "new-session", "-d", "-s", "Example")
        if COLD:
            socket_path.rename(root / "away.sock")
        with window_manager(env, OUT), open_window(ROOT, env, library, OUT, (W, H)) as ui:
            if COLD:
                # OCR misses the accent button. Wait for the command, then
                # exercise the actual default action with the keyboard.
                wait_for((root / "checked").exists, "upgrade check", 60)
                ui.shot("1-cold")
                ui.key("Return")
                wait_for((root / "starting").exists, "start request", 30)
                ui.shot("2-starting")
                (root / "refuse").touch()
                wait_for((root / "refused").exists, "setup refusal", 30)
                ui.shot("3-refused")
                (root / "updating").touch()
                ui.key("Return")
                wait_for((root / "blocked").exists, "upgrade on retry", 30)
                ui.shot("4-updating")
                sys.exit(0)
            if not ui.wait("documents", tries=60, **PANE):
                sys.exit("missing New pane for the profile")
            away = socket_path.rename(root / "away.sock")
            if RAIL or STOPPED:
                wait_for((root / "checked").exists, "upgrade check", 90)
                ui.scroll((W + PANEL) // 2, H // 2)
                ui.shot("1-rail-pane" if RAIL else "1-stopped-pane")
                if STOPPED:
                    if not ui.click("AGENTS", max_x=PANEL):
                        sys.exit("missing AGENTS")
                    ui.scroll((W + PANEL) // 2, H // 2)
                    ui.shot("2-folded-pane")
                sys.exit(0)
            # The agents panel keeps its last good read through a short outage.
            if not ui.wait("Interface", max_x=PANEL, min_y=H // 2, tries=50):
                sys.exit("missing Core notice in the agents panel")
            if NARROW:
                sys.exit(narrow(ui))
            choosers(ui, "1-unavailable", "automatically")
            away.rename(socket_path)
            if not ui.wait("Example", tries=30, **PANE):
                sys.exit("the session did not return on its own")
            ui.shot("2-returned")
            ui.key("Escape")
            served["machine"] = dict(id="b" * 16)
            choosers(ui, "3-changed", "Profiles")
            ui.key("Escape")
            if W < 1200:
                ui.resize(1200, 800)
            ui.key("ctrl+comma")
            opened = ui.click("Profiles", tries=30) and ui.wait("Join", tries=30) and ui.wait("Work")
            ui.shot("4-profiles")
            if not opened:
                sys.exit("missing profile in Settings")
    finally:
        server.shutdown()
        server.server_close()
        run_command(env, *tmux, "kill-server", check=False)
