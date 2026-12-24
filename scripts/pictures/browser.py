#!/usr/bin/env python3
"""Shoot a Browser view under Xvfb: an agent's clean browser with a 1440x900
page, in a narrow window and then in one of the size given.

Usage: xvfb-run -a -s "-screen 0 3840x2400x24" dbus-run-session \
         python3 browser.py ROOT OUT VIEW [THEME] [WIDTH HEIGHT]
VIEW: 2x or 1x, the scale the browser draws at. ZOOM=200 draws the app at 200%,
as on a 2x screen; WIDTH and HEIGHT stay the window's pixels. The browser is the
stand-in of chrome.py, and the last JPEG it sent is kept as frame.jpg. HOME, XDG
and tmux are private to this run.
"""
import http.server, os, sys, tempfile, time
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
if len(sys.argv) < 4 or sys.argv[3] not in ("1x", "2x"):
    sys.exit(__doc__)
ROOT, OUT, SCALE = Path(sys.argv[1]), Path(sys.argv[2]), int(sys.argv[3][0])
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
ZOOM = int(os.environ.get("ZOOM", "100"))
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()
from chrome import Chrome
from linux_smoke import prepare_profile_env, send_json, start_unix_server, write_library
from window import open_window, window_manager

TARGET, TITLE, URL = "8E2C1F0B7A94D3E5", "Changelog", "https://example.com/changelog"

with tempfile.TemporaryDirectory(prefix="ai-browser-") as d:
    root = Path(d)
    env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\ninterface_size = {ZOOM}\n')
    chrome = Chrome(root, target=TARGET, title=TITLE, url=URL, scale=SCALE, last_jpeg=OUT / "frame.jpg")
    browser = dict(agent="web-reader", session="web_reader", open=True, window=False, target=TARGET, tabs=1,
                   started_at=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - 600)),
                   pages=[dict(id=TARGET, url=URL, title=TITLE)],
                   devtools=chrome.endpoint)
    agent = dict(name="web-reader", registration_id="r-web-reader", runtime="claude", model=None, role="main", state="idle", online=True,
                 state_since=time.time() - 300, dir="/work/web-reader", machine=dict(id=served["machine"]["id"], name="linux-build-1"),
                 browser=dict(session="web_reader", open=True, window=False))

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.partition("?")[0]
            status, body = 200, dict(items=[], has_more=False, next_cursor=None, requests=[], runs=[], browsers=[], sign_ins=[], total=0)
            if path == "/health":
                body = dict(status="ok", version="0.5.5")
            elif path == "/api/profile":
                body = served
            elif path == "/api/agents":
                body = dict(items=[agent])
            elif path == "/api/agents/web-reader/browser":
                body = browser
            elif path.startswith("/api/conversations") or path == "/api/stream":
                status, body = 404, {}
            send_json(self, status, body)

        def do_POST(self):
            send_json(self, 404, {})

        do_PUT = do_DELETE = do_PATCH = do_POST

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)
    leaf = dict(id="000000000003", agent=None)
    library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002",
             tabs=[dict(id="000000000002", name="Release", focus=leaf["id"], tree=leaf)])]))
    try:
        with window_manager(env, OUT), open_window(ROOT, env, library, OUT, (1100 * ZOOM // 100, 800 * ZOOM // 100)) as ui:
            # The page's row under its agent, in the navigation panel.
            if not ui.click(TITLE, tries=60, max_x=270 * ZOOM // 100):
                ui.shot("missing-page")
                sys.exit("the page has no row to open")
            for name, size in (("1-narrow", None), ("2-wide", (W, H))):
                if size:
                    ui.resize(*size)
                time.sleep(2)  # The pane settles, and the frame it then asks for comes.
                ui.still()
                ui.shot(name)
    finally:
        for running in (server, chrome):
            running.shutdown()
            running.server_close()
