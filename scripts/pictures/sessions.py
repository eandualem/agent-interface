#!/usr/bin/env python3
"""New pane and Attach session when Core goes away, returns, then answers
for another machine. Run with scripts/pictures/draw.sh OUT sessions.
At 640x420, sessions:narrow shows the narrowest panel and unfolds Fleet by hand.
"""
import http.server, sys, tempfile
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
from linux_smoke import prepare_profile_env, run_command, send_json, start_unix_server, write_library
from window import open_window, window_manager

ROOT, OUT = Path(sys.argv[1]), Path(sys.argv[2])
NARROW = sys.argv[3] == "narrow"
THEME, W, H = sys.argv[4], int(sys.argv[5]), int(sys.argv[6])
PANEL = 140 if NARROW else 270
PANE = dict(min_x=PANEL)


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


def choosers(ui, name, word):
    # The message follows the last choice, below the fold in a short pane.
    def shown():
        if found := ui.find(word, **PANE):
            return found
        ui.scroll((W + 270) // 2, H // 2)

    pane = ui.poll(shown, 40)
    ui.shot(name + "-pane")
    ui.key("ctrl+shift+a")
    attach = ui.wait("Attach", tries=30, **PANE) and ui.wait(word, tries=30, **PANE)
    ui.shot(name + "-attach")
    if not pane or not attach:
        sys.exit(f"missing {word} in a chooser")


with tempfile.TemporaryDirectory(prefix="ai-sessions-") as d:
    root = Path(d)
    panel = f"sidebar_width = {PANEL}\n" if NARROW else ""
    env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n{panel}')

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.partition("?")[0]
            if path == "/health":
                return send_json(self, 200, dict(status="ok", version="0.5.6"))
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
        with window_manager(env, OUT), open_window(ROOT, env, library, OUT, (W, H)) as ui:
            if not ui.wait("documents", tries=60, **PANE):
                sys.exit("missing New pane for the profile")
            away = socket_path.rename(root / "away.sock")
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
