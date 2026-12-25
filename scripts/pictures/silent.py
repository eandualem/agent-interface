#!/usr/bin/env python3
"""Shoot what the app says of agents nobody knows about: one whose machine is
out of reach, one whose machine has not reported since the home restarted, and
one here that the home itself lists as not known.
Plans, Team's tip, the agent's menu, the card beside its name and both Agent
cards; and files on their way to an agent, over its terminal. Last, the menu and
the pane of the one here while the home says that tmux here does not fit together,
with that sentence over the agents.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 silent.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run; the service is a stand-in. It holds
the file it is sent until that picture is taken. A picture that does not show
what it is for is saved as NAME-missed.png, and the run exits 1.
"""
import base64, hashlib, http.server, json, subprocess, sys, tempfile, threading, time
from contextlib import contextmanager
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
if len(sys.argv) < 4 or sys.argv[3] != "-":
    sys.exit(__doc__)
ROOT, OUT = Path(sys.argv[1]), Path(sys.argv[2])
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()
from linux_smoke import DEFAULT_MACHINE, prepare_profile_env, send_json, start_unix_server, terminate_processes, write_library
from window import open_window, window_manager

START, PANEL = time.time(), 270


def ago(seconds):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(START - seconds))


def registration(name):
    return hashlib.sha256(name.encode()).hexdigest()[:32]


HERE = dict(id=DEFAULT_MACHINE, name="laptop")
AWAY, QUIET, BUILD = (dict(id=c * 64, name=name) for c, name in (("b", "build-box"), ("c", "test-box"), ("d", "linux-build-2")))
# The time test-box was last heard stays the same, so it has not reported.
MACHINES = [dict(HERE, home=True, state="online"), dict(AWAY, home=False, state="offline", last_seen=ago(300)),
            dict(QUIET, home=False, state="online", last_seen=ago(60)), dict(BUILD, home=False, state="online", last_seen=ago(5))]
# name: (machine, state, its source, the work it is on)
AGENTS = {
    "scout": (AWAY, "offline", "push", "Collect what changed since the last release"),
    "moss": (QUIET, "offline", "default", "Take the old samples out of the test data"),
    "harbor": (BUILD, "busy", "push", "Run the whole suite on the release branch"),
    "atlas": (HERE, "idle", "push", "Compare the two layouts of the start page"),
    "beacon": (HERE, "offline", "push", "Check the links in the guide"),
    "willow": (HERE, "unknown", "default", None),
    "docs-coder": (HERE, "busy", "push", None),
}
# A stopped agent keeps its row in the panel while it leads a swarm.
SWARM = dict(name="docs", status="developing", initiator="scout", coordinator="docs-coder", members=[dict(name="docs-coder")])
SCREEN = ["Running the whole suite on the release branch.", "Send me a picture of the page that looks wrong."]
# What the home says of the tmux here, once `misfit` is set.
TMUX = ("The tmux server that runs on this computer is of another version than its tmux program, so the two "
        "cannot talk to each other. Close all agents, then open them again.")
misfit = threading.Event()
NOTHING = dict(items=[], has_more=False, next_cursor=None, requests=[], runs=[], browsers=[], sign_ins=[], total=0)


def agent(name):
    machine, state, source, _ = AGENTS[name]
    member = dict(role="swarm_member", tags=["swarm:docs"], superior="scout") if name == "docs-coder" else dict(role="main", tags=[])
    return dict(name=name, registration_id=registration(name), runtime="claude", model=None, state=state, state_source=source,
                online=state not in ("offline", "unknown"), state_since=START - 7200, dir="/work/" + name, machine=machine, **member)


def plan(name):
    shown = dict(state="active", shown_as="now")
    work = dict(node_id=name + "-work", title=AGENTS[name][3], **shown)
    return dict(author_id=registration(name), author_name=name, agent_name=name, revision_id="r", updated_at=ago(1800),
                directions=[dict(node_id=name + "-direction", title="Get the release ready", work=[work], **shown)])


PLANS = [plan(name) for name in AGENTS if AGENTS[name][3]]


def answers(served):
    return {
        "/health": dict(status="ok", version="0.5.5", **(dict(tmux_mismatch=TMUX) if misfit.is_set() else {})),
        "/api/profile": served,
        "/api/agents": dict(items=[agent(name) for name in AGENTS]),
        "/api/swarms": dict(items=[SWARM]),
        "/api/status/services": dict(machines=MACHINES),
        "/api/agent-plans": dict(plans=PLANS),
        **{f"/api/agent-plans/{plan['author_id']}": plan for plan in PLANS},
        **{f"/api/agents/{name}/inspect": dict(agent(name), known=True, description="Example agent of this picture.") for name in AGENTS},
    }


# Another program with a picture copied, as a person has one before pasting it.
# GTK 3 is there: the app's own web pages need it.
COPIED = """
import ctypes
gtk = ctypes.CDLL("libgtk-3.so.0")
pointer = ctypes.c_void_p
for made in (gtk.gdk_atom_intern, gtk.gtk_clipboard_get, gtk.gdk_pixbuf_new):
    made.restype = pointer
if not gtk.gtk_init_check(None, None):
    raise SystemExit("no display")
picture = pointer(gtk.gdk_pixbuf_new(0, 0, 8, 64, 64))
gtk.gdk_pixbuf_fill(picture, 0x336699ff)
gtk.gtk_clipboard_set_image(pointer(gtk.gtk_clipboard_get(pointer(gtk.gdk_atom_intern(b"CLIPBOARD", 0)))), picture)
print("copied", flush=True)
gtk.gtk_main()
"""


@contextmanager
def picture_copied(env):
    program = subprocess.Popen([sys.executable, "-c", COPIED], env=dict(env, GDK_BACKEND="x11"), stdout=subprocess.PIPE, text=True)
    try:
        if program.stdout.readline().strip() != "copied":
            print("missing a copied picture")
        yield
    finally:
        terminate_processes(program)


sending, taken = threading.Event(), threading.Event()  # the file is on its way; its picture is taken
MISSED = []


def missed(name, why):
    """Fail the run for `why`. A picture that is there already is renamed."""
    print("missing", why, "in", name)
    MISSED.append(f"{name}: {why}")
    if (OUT / f"{name}.png").exists():
        (OUT / f"{name}.png").rename(OUT / f"{name}-missed.png")


def shot(ui, name, shown, absent=()):
    """Save the picture `name`. Each of `shown`, a word and the part of the window
    it stands in, has to be there before and after, and none of `absent`."""
    wrong = next((word for word, part in shown if not ui.wait(word, tries=30, **part)), None)
    wrong = wrong or next((f"a window without {word}" for word, part in absent if ui.find(word, **part)), None)
    ui.shot(name, rest=False)
    wrong = wrong or next((f"{word} to the end" for word, part in shown if not ui.poll(lambda: ui.find(word, **part), 10)), None)
    if wrong:
        missed(name, wrong)


def redness(ui, found):
    """How much more red than green or blue the ground of `found` has, up to 1."""
    ui.grab(OUT / "current.png")
    box = "{width}x{height}+{left}+{top}".format(**found)
    mean = ui.command("convert", str(OUT / "current.png"), "-crop", box, "+repage", "-format", "%[fx:mean.r] %[fx:mean.g] %[fx:mean.b]", "info:")
    red, green, blue = map(float, mean.split())
    return red - max(green, blue)


def draw(ui, env):
    panel, view = dict(max_x=PANEL), dict(min_x=PANEL + 10, max_y=H - 40)
    status = dict(min_x=W // 2, min_y=H - 40, last=True, tries=30)
    middle = (PANEL + W) // 2

    # The Agent cards beside each other, as the window opens.
    left, right = dict(min_x=PANEL, max_x=middle), dict(min_x=middle)
    heads = [dict(part, min_y=40, max_y=125) for part in (left, right)]
    ui.wait("scout", tries=60, **panel)
    ui.hover_at(5, 5)
    shot(ui, "5-agent-cards", [("reach", left), ("report", right), *(("unknown", head) for head in heads)],
         [(word, head) for head in heads for word in ("Resume", "Start")])

    # A picture pasted into a terminal, while the service holds it.
    name, over = "6-sending-files", dict(min_x=PANEL)
    if ui.click("harbor", tries=30, **panel) and ui.wait("suite", tries=30, **over):
        ui.click_at(middle, H // 2)
        with picture_copied(env):
            ui.key("ctrl+shift+v")
            if not sending.wait(30):
                missed(name, "the file at the service")
            shot(ui, name, [("Sending", over), ("files", over)])
            words = ui.find("Sending", **over)
            if words and redness(ui, words) > 0.12:
                missed(name, "a calm ground")
        taken.set()
        ui.poll(lambda: not ui.find("Sending", **over), 20)
    else:
        missed(name, "a terminal")
    taken.set()

    # What the panel opens for the agent out of reach: its card, then its menu.
    row = ui.hover("scout", tries=30, **panel)
    beside = dict(min_x=PANEL, max_x=PANEL + 420)
    shot(ui, "4-hover-card", [("Unknown", beside), ("reach", beside)], [("Stopped", beside)])
    if row:
        ui.click_on(row, button=3)
    menu = dict(max_x=W // 2, min_y=row["top"] if row else 0)
    shot(ui, "3-agent-menu", [("reach", menu), ("Restart", menu), ("Stop", menu)], [("Resume", menu), ("Start", menu)])
    ui.key("Escape")
    # The home does not know of this one, on a machine that is there: it can be started.
    # Its row is so low that the menu opens upward, over the rows above.
    ui.click("willow", button=3, tries=30, **panel)
    menu = dict(max_x=W // 2, min_y=H // 2)
    shot(ui, "7-menu-not-known", [("known", menu), ("Stop", menu), ("Resume", menu), ("Start", menu)])
    ui.key("Escape")

    # The quick views. Only the agent that did stop can be resumed.
    ui.click("Plans", **status)
    ui.hover_at(5, 5)
    unknown = ui.wait("KNOWN", tries=30, **view)
    rows = dict(view, min_y=unknown["top"] if unknown else 0)
    shot(ui, "1-plans", [("KNOWN", view), ("reach", rows), ("report", rows), ("Resume", view)], [("Resume", rows)])
    ui.key("Escape")
    ui.click("Team", **status)
    row = ui.hover("scout", tries=30, **view)
    line = dict(view, min_y=row["top"] - 12, max_y=row["top"] + row["height"] + 12) if row else view
    shot(ui, "2-team-tip", [("reach", view), ("Resume", view)], [("Resume", line)])
    ui.key("Escape")

    # The terminal of the one here that the home does not know of: there is no session.
    name = "8-pane-not-known"
    ui.click("willow", tries=30, **panel)
    shot(ui, name, [("known", over), ("menu", over)], [("Resume", over), ("unavailable", over)])
    words = ui.find("known", **over)
    if words and redness(ui, words) > 0.02:
        missed(name, "a calm colour")

    # The home says that tmux here does not fit together: that agent cannot be started.
    # Another agent's terminal is beside the menu, so that its words are the menu's.
    # Both agents have a tab of their name by now, higher in the panel than their rows.
    agents = dict(panel, min_y=H // 2)
    misfit.set()
    ui.wait("tmux", tries=30, **panel)
    ui.click("harbor", tries=30, **agents)
    ui.wait("suite", tries=30, **over)
    ui.click("willow", button=3, tries=30, **agents)
    shot(ui, "9-menu-tmux", [("known", menu), ("Stop", menu)], [("Resume", menu), ("Start", menu)])
    ui.key("Escape")
    ui.click("willow", tries=30, **agents)
    ui.hover_at(5, 5)
    sentence = [(word, panel) for word in ("tmux", "version", "again")]
    shot(ui, "10-pane-tmux", [*sentence, ("known", over), ("opens", over)], [("menu", over), ("unavailable", over)])


with tempfile.TemporaryDirectory(prefix="ai-silent-") as d:
    root = Path(d)
    env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n[status_row]\noff = []\n')

    def frame(**fields):
        return json.dumps(fields).encode() + b"\n"

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.partition("?")[0]
            if path.startswith("/api/conversations") or path == "/api/stream":
                return send_json(self, 404, {})
            send_json(self, 200, answers(served).get(path, NOTHING))

        def do_POST(self):
            sent = self.rfile.read(int(self.headers.get("Content-Length") or 0))
            print("sent", self.path, flush=True)
            if self.path == "/api/terminals/open" and json.loads(sent).get("agent") == "harbor":
                return self.terminal()
            if self.path.startswith("/api/agents/harbor/files?"):
                sending.set()
                taken.wait()
                copy = dict(path="/copy/Clipboard.png", bytes=len(sent), media_type=self.headers.get("Content-Type"))
                return send_json(self, 201, copy)
            send_json(self, 404, {})

        do_PUT = do_DELETE = do_PATCH = do_POST

        def terminal(self):
            """The agent's terminal, until the app closes it."""
            text = "\r\n".join(["", *SCREEN, "", "> "])
            self.wfile.write(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: agent-interface-terminal-v1\r\n\r\n"
                             + frame(type="opened", agent="harbor", access="type", cols=100, rows=40)
                             + frame(type="output", data_b64=base64.b64encode(text.encode()).decode())
                             + frame(type="repaint_end"))
            for _ in self.rfile:
                pass

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)
    cards = [dict(id=f"00000000000{n}", agent=None, view="agent", view_agent=name, view_section="overview",
                  view_registration_id=registration(name)) for n, name in ((4, "scout"), (5, "moss"))]
    tree = dict(id="000000000003", direction="right", ratio=0.5, first=cards[0], second=cards[1])
    library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002",
             tabs=[dict(id="000000000002", name="Release", focus=cards[0]["id"], tree=tree)])]))
    try:
        with window_manager(env, OUT), open_window(ROOT, env, library, OUT, (W, H)) as ui:
            draw(ui, env)
            print("done")
    finally:
        taken.set()
        server.shutdown()
        server.server_close()

if MISSED:
    sys.exit("missing " + "; ".join(MISSED))
