"""One program in one pane of one private tmux server, watched from its first byte."""
import collections, os, re, shutil, subprocess, tempfile, time
from pathlib import Path

DARK, LIGHT = ("ffffff", "18191d"), ("2f3033", "f8f7f4")     # Dark's and Light's own text and ground

def report(pane, colours):
    """The very lines the app sends (panes.rs, unreported_colors)."""
    out = ""
    for code, c in zip((10, 11), colours):
        r, g, b = c[:2], c[2:4], c[4:]
        out += f'refresh-client -r "{pane}:\\033]{code};rgb:{r}{r}/{g}{g}/{b}{b}\\033\\\\"\n'
    return out

class Pane:
    def __init__(self, tmux, command, env, cwd, size=(120, 50)):
        self.dir = Path(tempfile.mkdtemp(prefix="pane-", dir=os.environ.get("PROBE_TMP")))
        self.raw = self.dir / "raw"
        self.client = None
        self.env = {"PATH": env["PATH"], "HOME": env["HOME"], "LANG": "C.UTF-8", "TMUX_TMPDIR": str(self.dir), "SHELL": "/bin/sh"}
        self.tmux_cmd = [tmux, "-S", str(self.dir / "s"), "-f", str(self.dir / "conf")]
        (self.dir / "conf").write_text("set -g default-terminal tmux-256color\nset -g status off\nset -g remain-on-exit on\n")
        # The program waits for a line, so that the log has its first byte. It starts as Core starts
        # an agent, from an empty environment: tmux's own COLORTERM is there only if `env` has it.
        exports = " ".join(f"{k}={sh(v)}" for k, v in env.items())
        self.run("new-session", "-d", "-x", str(size[0]), "-y", str(size[1]), "-c", str(cwd),
                 f'read go; exec env -i TERM="$TERM" TMUX="$TMUX" TMUX_PANE="$TMUX_PANE" {exports} {command}')
        self.pane = self.run("display", "-p", "#{pane_id}").strip()
        if not self.pane.startswith("%"): raise RuntimeError("the tmux server did not start: " + self.last)
        self.run("pipe-pane", "-O", f"cat > {self.raw}")

    def run(self, *args):
        done = subprocess.run(self.tmux_cmd + list(args), env=self.env, capture_output=True, text=True, timeout=10)
        self.last = done.stderr
        return done.stdout

    def attach(self, colours=None):
        self.client = subprocess.Popen(self.tmux_cmd + ["-C", "attach"], env=self.env, stdin=subprocess.PIPE,
                                       stdout=open(self.dir / "client", "wb"), stderr=subprocess.STDOUT)
        self.say("refresh-client -C 120x50\n")
        if colours: self.tell(colours)
        time.sleep(0.3)

    def say(self, line):
        self.client.stdin.write(line.encode()); self.client.stdin.flush()

    def tell(self, colours): self.say(report(self.pane, colours))

    def start(self): self.run("send-keys", "-t", self.pane, "Enter")

    def keys(self, *keys, text=None):
        if text is not None: self.run("send-keys", "-t", self.pane, "-l", text)
        if keys: self.run("send-keys", "-t", self.pane, *keys)

    def screen(self, styles=False, whole=False):
        """`whole` keeps the spaces at the end of a line, which may have a ground of their own."""
        return self.run("capture-pane", "-p", "-t", self.pane, *(["-e"] if styles else []), *(["-N"] if whole else []))

    def settle(self, least=1.0, quiet=1.2, most=15.0, until=None):
        """Until nothing is drawn any more, or `until` is on the screen."""
        begin, size, since = time.time(), -1, time.time()
        while time.time() - begin < most:
            now = self.raw.stat().st_size if self.raw.exists() else 0
            if now != size: size, since = now, time.time()
            if until:
                if re.search(until, self.screen()): return True
            elif time.time() - begin > least and time.time() - since > quiet: return True
            time.sleep(0.15)
        return not until

    def errors(self):
        text = (self.dir / "client").read_text(errors="replace") if self.client else ""
        return re.findall(r"(?s)%begin [^\n]*\n(.*?)%error", text)

    def close(self):
        if self.client: self.client.stdin.close()
        self.run("kill-server")
        if self.client: self.client.wait(5)
        shutil.rmtree(self.dir, ignore_errors=True)

def kinds(captured):
    """How many cells have their text or ground in each kind of colour, and how many are dim or inverse."""
    count = collections.Counter()
    for (fg, bg, attrs), (cells, _) in styles(captured).items():
        for colour in (fg, bg):
            count["default" if colour == "d" else "24 bits" if colour[0] == "#" else "the 16" if int(colour) < 16 else "the 256"] += cells
        count["dim"] += cells * ("f" in attrs); count["inverse"] += cells * ("r" in attrs)
    return dict(count)

def sh(text): return "'" + str(text).replace("'", "'\\''") + "'"

ASKS = [("OSC 10", rb"\x1b\]10;\?"), ("OSC 11", rb"\x1b\]11;\?"), ("OSC 12", rb"\x1b\]12;\?"), ("OSC 4", rb"\x1b\]4;\d+;\?"),
        ("2031 asked", rb"\x1b\[\?2031\$p"), ("2031 on", rb"\x1b\[\?2031h"), ("996", rb"\x1b\[\?996n"),
        ("sets OSC 10/11", rb"\x1b\]1[01];[^?]"), ("truecolour query", rb"\x1bP\+q|\x1b\[>0?q")]

def asked(raw): return {name: len(re.findall(p, raw)) for name, p in ASKS if re.search(p, raw)}

def styles(captured):
    """(foreground, background, attributes) -> [cells that show something, a sample], from capture-pane -e."""
    seen = collections.OrderedDict()
    fg, bg, attrs = "d", "d", set()
    names = {1: "b", 2: "f", 3: "i", 4: "u", 7: "r"}
    for line in captured.split("\n"):
        for sgr, text in re.findall(r"(?:\x1b\[([\d;:]*)m)|([^\x1b]+)", re.sub(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[()][A-B0]|[\x0e\x0f]", "", line)):
            if text:
                shown = text.strip() if bg == "d" and "r" not in attrs else text
                if shown:
                    entry = seen.setdefault((fg, bg, "".join(sorted(attrs)) or "-"), [0, ""])
                    entry[0] += len(shown.replace(" ", "")) or 1
                    if len(entry[1]) < 34: entry[1] = (entry[1] + "·" + shown.strip()).strip("·")[:34]
                continue
            codes = [int(c or 0) for c in re.split("[;:]", sgr)] if sgr else [0]
            at = 0
            while at < len(codes):
                c = codes[at]
                if c == 0: fg, bg, attrs = "d", "d", set()
                elif c in names: attrs.add(names[c])
                elif c == 22: attrs -= {"b", "f"}
                elif c in (23, 24, 27): attrs.discard({23: "i", 24: "u", 27: "r"}[c])
                elif 30 <= c <= 37: fg = str(c - 30)
                elif 90 <= c <= 97: fg = str(c - 82)
                elif 40 <= c <= 47: bg = str(c - 40)
                elif 100 <= c <= 107: bg = str(c - 92)
                elif c == 39: fg = "d"
                elif c == 49: bg = "d"
                elif c in (38, 48, 58):
                    if codes[at + 1] == 5: value, at = str(codes[at + 2]), at + 2
                    else: value, at = "#%02x%02x%02x" % tuple(codes[at + 2:at + 5]), at + 4
                    if c == 38: fg = value
                    elif c == 48: bg = value
                at += 1
    return seen
