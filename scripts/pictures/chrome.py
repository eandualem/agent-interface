"""A browser with one still page, for the picture scripts beside this file: a
stand-in that answers the app's DevTools messages, and sends the page fitted to
the size asked as Chrome fits it, as PNG or JPEG as asked. Each size asked is
printed.
"""
import base64, hashlib, json, socketserver, struct, subprocess, threading

PAGE = (1440, 900)
TEXT = "The quick brown fox jumps over the lazy dog, 0123456789.\nSmall words show first what a stretched picture loses."
CODE = "fn room(area: Size, page: Size) -> Size {\n    let side = |points, css| points.min(css);\n    size(side(area.w, page.w), side(area.h, page.h))\n}"


def draw_page(path, scale, title):
    """The page as a browser at `scale` draws it: text, code, colours and thin lines."""
    font, mono = (subprocess.run(["fc-match", "-f", "%{file}", kind], capture_output=True, text=True, check=True).stdout
                  for kind in ("sans", "monospace"))
    s = scale
    args = ["convert", "-size", f"{PAGE[0] * s}x{PAGE[1] * s}", "xc:white", "-font", font, "-fill", "#1f2328"]

    def write(x, y, size, text, color="#1f2328", face=font):
        args.extend(["-font", face, "-fill", color, "-pointsize", str(size * s), "-annotate", f"+{x * s}+{y * s}", text])
    write(40, 60, 28, title)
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


class DevTools(socketserver.StreamRequestHandler):
    """A browser's DevTools endpoint: one WebSocket, one page."""

    def fitted(self, limit, png):
        """The page as a PNG or JPEG no larger than `limit`, never enlarged."""
        w, h = (side * self.server.scale for side in PAGE)
        by = min(1, limit[0] / w, limit[1] / h) if limit else 1
        size = f"{round(w * by)}x{round(h * by)}"
        print("asked for", "x".join(map(str, limit)) if limit else "the whole page", "sent", size, "PNG" if png else "JPEG", flush=True)
        how = ["png:-"] if png else ["-sampling-factor", "4:2:0", "-quality", "90", "jpeg:-"]
        resize = [] if by == 1 else ["-resize", f"{size}!"]
        frame = subprocess.run(["convert", str(self.server.picture), *resize, *how], check=True, timeout=120, stdout=subprocess.PIPE).stdout
        if self.server.last_jpeg and not png:
            self.server.last_jpeg.write_bytes(frame)
        return base64.b64encode(frame).decode()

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
        page = self.server.page
        results = {"Target.getTargets": dict(targetInfos=[page]), "Target.attachToTarget": dict(sessionId="S1"),
                   "Target.getTargetInfo": dict(targetInfo=page)}
        while (asked := self.hear()):
            method, session = asked["method"], {k: asked[k] for k in ("sessionId",) if k in asked}
            self.tell(id=asked["id"], result=results.get(method, {}), **session)
            if method == "Page.startScreencast":
                sizes = asked["params"].get("maxWidth"), asked["params"].get("maxHeight")
                data = self.fitted(sizes if all(sizes) else None, asked["params"]["format"] == "png")
                self.tell(method="Page.screencastFrame", **session,
                          params=dict(data=data, sessionId=asked["id"], metadata=dict(deviceWidth=PAGE[0], deviceHeight=PAGE[1])))


class Chrome(socketserver.ThreadingTCPServer):
    """A browser on a free port of this machine that shows the page `target`,
    drawn at `scale` into the folder `root`; at `endpoint` once made. The last
    JPEG it sent is kept as `last_jpeg`, when given."""
    daemon_threads = True

    def __init__(self, root, *, target, title, url, scale=1, last_jpeg=None):
        super().__init__(("127.0.0.1", 0), DevTools)
        self.page = dict(targetId=target, type="page", url=url, title=title)
        self.scale, self.last_jpeg, self.picture = scale, last_jpeg, root / f"page-{self.server_address[1]}.png"
        self.endpoint = f"ws://127.0.0.1:{self.server_address[1]}/devtools/browser/pictures"
        draw_page(self.picture, scale, title)
        threading.Thread(target=self.serve_forever, daemon=True).start()
