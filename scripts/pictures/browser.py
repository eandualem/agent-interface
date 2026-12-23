#!/usr/bin/env python3
"""Shoot a Browser view under Xvfb: an agent's clean browser with a 1440x900
page, in a narrow window and then in one of the size given.

Usage: xvfb-run -a -s "-screen 0 3840x2400x24" dbus-run-session \
         python3 browser.py ROOT OUT VIEW [THEME] [WIDTH HEIGHT]
VIEW: 2x or 1x, the scale the browser draws at. ZOOM=200 draws the app at 200%,
as on a 2x screen; WIDTH and HEIGHT stay the window's pixels. The browser is a
stand-in that answers the app's DevTools messages with one still page, fitted
to the size asked as Chrome fits it, as PNG or JPEG as asked. Each size asked is
printed, and the last JPEG sent is kept as frame.jpg. HOME, XDG and tmux are private to this run.
"""
import base64, hashlib, http.server, json, os, socketserver, struct, subprocess, sys, tempfile, threading, time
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
from linux_smoke import prepare_profile_env, send_json, start_unix_server, write_library
from window import open_window, window_manager

PAGE, TARGET, TITLE, URL = (1440, 900), "8E2C1F0B7A94D3E5", "Changelog", "https://example.com/changelog"
TEXT = "The quick brown fox jumps over the lazy dog, 0123456789.\nSmall words show first what a stretched picture loses."
CODE = "fn room(area: Size, page: Size) -> Size {\n    let side = |points, css| points.min(css);\n    size(side(area.w, page.w), side(area.h, page.h))\n}"


def draw_page(path):
    """The page as a browser at SCALE draws it: text, code, colours and thin lines."""
    font, mono = (subprocess.run(["fc-match", "-f", "%{file}", kind], capture_output=True, text=True, check=True).stdout
                  for kind in ("sans", "monospace"))
    s = SCALE
    args = ["convert", "-size", f"{PAGE[0] * s}x{PAGE[1] * s}", "xc:white", "-font", font, "-fill", "#1f2328"]

    def write(x, y, size, text, color="#1f2328", face=font):
        args.extend(["-font", face, "-fill", color, "-pointsize", str(size * s), "-annotate", f"+{x * s}+{y * s}", text])
    write(40, 60, 28, "Changelog")
    for column in range(3):
        for row in range(6):
            x, y = 40 + column * 460, 110 + row * 130
            if (column + row) % 3 == 1:
                args.extend(["-fill", "#f3f4f6", "-draw", f"rectangle {x * s},{(y - 18) * s} {(x + 430) * s},{(y + 74) * s}"])
                write(x + 10, y, 12, CODE, "#0550ae", mono)
            else:
                write(x, y, 13, TEXT)
                write(x, y + 46, 13, "A link in blue", "#0969da")
                write(x + 140, y + 46, 13, "An error in red", "#d1242f")
                args.extend(["-fill", "#d0d7de", "-draw", f"rectangle {x * s},{(y + 62) * s} {(x + 430) * s},{(y + 63) * s - 1}"])
    subprocess.run([*args, str(path)], check=True, timeout=120)


def fitted(master, limit, png):
    """The page as a PNG or JPEG no larger than `limit`, never enlarged."""
    w, h = PAGE[0] * SCALE, PAGE[1] * SCALE
    by = min(1, limit[0] / w, limit[1] / h) if limit else 1
    size = f"{round(w * by)}x{round(h * by)}"
    print("asked for", "x".join(map(str, limit)) if limit else "the whole page", "sent", size, "PNG" if png else "JPEG", flush=True)
    frame = master.with_name("frame.png") if png else OUT / "frame.jpg"
    how = [] if png else ["-sampling-factor", "4:2:0", "-quality", "90"]
    resize = [] if by == 1 else ["-resize", f"{size}!"]
    subprocess.run(["convert", str(master), *resize, *how, str(frame)], check=True, timeout=120)
    return base64.b64encode(frame.read_bytes()).decode()


class DevTools(socketserver.StreamRequestHandler):
    """A browser's DevTools endpoint: one WebSocket, one page."""

    def tell(self, **message):
        body = json.dumps(message).encode()
        n = len(body)
        size = bytes([n]) if n < 126 else b"\x7e" + struct.pack(">H", n) if n < 65536 else b"\x7f" + struct.pack(">Q", n)
        self.wfile.write(b"\x81" + size + body)

    def hear(self):
        """The client's next text, or None once it closes. Its messages are short and whole."""
        while True:
            head = self.rfile.read(2)
            if len(head) < 2 or head[0] & 15 == 8:
                return None
            n = head[1] & 127
            if n > 125:
                n = int.from_bytes(self.rfile.read(2 if n == 126 else 8), "big")
            mask, body = self.rfile.read(4), self.rfile.read(n)
            if head[0] & 15 == 1:
                return json.loads(bytes(b ^ mask[i % 4] for i, b in enumerate(body)))

    def handle(self):
        key = None
        while (line := self.rfile.readline().strip()):
            name, _, value = line.decode().partition(":")
            key = value.strip() if name.lower() == "sec-websocket-key" else key
        accept = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
        self.wfile.write(f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n".encode())
        page = dict(targetId=TARGET, type="page", url=URL, title=TITLE)
        results = {"Target.getTargets": dict(targetInfos=[page]), "Target.attachToTarget": dict(sessionId="S1"),
                   "Target.getTargetInfo": dict(targetInfo=page)}
        while (asked := self.hear()):
            method, session = asked["method"], {k: asked[k] for k in ("sessionId",) if k in asked}
            self.tell(id=asked["id"], result=results.get(method, {}), **session)
            if method == "Page.startScreencast":
                sizes = asked["params"].get("maxWidth"), asked["params"].get("maxHeight")
                data = fitted(self.server.master, sizes if all(sizes) else None, asked["params"]["format"] == "png")
                self.tell(method="Page.screencastFrame", **session,
                          params=dict(data=data, sessionId=asked["id"], metadata=dict(deviceWidth=PAGE[0], deviceHeight=PAGE[1])))


with tempfile.TemporaryDirectory(prefix="ai-browser-") as d:
    root = Path(d)
    env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\ninterface_size = {ZOOM}\n')
    socketserver.ThreadingTCPServer.daemon_threads = True
    chrome = socketserver.ThreadingTCPServer(("127.0.0.1", 0), DevTools)
    chrome.master = root / "page.png"
    draw_page(chrome.master)
    threading.Thread(target=chrome.serve_forever, daemon=True).start()
    browser = dict(agent="web-reader", session="web_reader", open=True, window=False, target=TARGET, tabs=1,
                   started_at=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - 600)),
                   pages=[dict(id=TARGET, url=URL, title=TITLE)],
                   devtools=f"ws://127.0.0.1:{chrome.server_address[1]}/devtools/browser/pictures")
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
