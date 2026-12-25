#!/usr/bin/env python3
"""Shoot the app while nobody runs: the panel's line with the number of stopped
agents, Jump and a new pane that find them, and the lines that starting them
leaves in Team and in Plans, one for each agent, in the smallest window. Last,
the panel as narrow as it gets.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 notices.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run; the service is a stand-in. It goes
on listing every agent as stopped, also the one whose start it accepts, so the
lines stay. A picture that does not show what it is for is saved as
NAME-missed.png, and the run exits 1.
"""
import hashlib, http.server, json, sys, tempfile, time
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
from linux_smoke import DEFAULT_MACHINE, prepare_profile_env, send_json, start_unix_server, write_library
from window import open_window, window_manager

# The panel's own width and its least, as in tokens.toml, and the smallest window.
START, PANEL, NARROWEST, SMALLEST = time.time(), 270, 140, (640, 420)
HERE, AWAY = dict(id=DEFAULT_MACHINE, name="laptop"), dict(id="b" * 64, name="build-box")
TYPED = "ar"  # a part of every agent's name


def ago(seconds):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(START - seconds))


def registration(name):
    return hashlib.sha256(name.encode()).hexdigest()[:32]


# What the service says to a start. None is a start that it accepts.
ANSWERS = {
    "harbor": "No saved conversation was found.",
    # The longest sentence known, as in silent.py.
    "parcel": "The tmux server that runs on this computer is of another version than its tmux program, so the two "
              "cannot talk to each other. Close all agents, then open them again.",
    "carpet": "The account of this agent is signed out.",
    "market": "The folder of this agent is gone.",
    "marble": "The agent exited before reaching its prompt.",
    "barge": None,
}
WORK = {
    "barge": "Check the links in the guide",
    "harbor": "Run the whole suite on the release branch",
    "parcel": "Collect what changed since the last release",
    "market": "Compare the two layouts of the start page",
    "carpet": "Take the old samples out of the test data",
    "marble": "Write down how a release is made",
    "harvest": "Build the packages for the other machine",  # the one out of reach
}
MACHINES = [dict(HERE, home=True, state="online"), dict(AWAY, home=False, state="offline", last_seen=ago(300))]
NOTHING = dict(items=[], has_more=False, next_cursor=None, requests=[], runs=[], browsers=[], sign_ins=[], total=0)


def agent(name):
    return dict(name=name, registration_id=registration(name), runtime="claude", model=None, state="offline", state_source="push",
                online=False, state_since=START - 7200, dir="/work/" + name, machine=HERE if name in ANSWERS else AWAY, role="main", tags=[])


def plan(name):
    shown = dict(state="active", shown_as="now")
    work = dict(node_id=name + "-work", title=WORK[name], **shown)
    return dict(author_id=registration(name), author_name=name, agent_name=name, revision_id="r", updated_at=ago(1800),
                directions=[dict(node_id=name + "-direction", title="Get the release ready", work=[work], **shown)])


PLANS = [plan(name) for name in WORK]
MISSED = []


def shot(ui, name, shown):
    """Save the picture `name`. Each of `shown`, a word and the part of the window
    it stands in, has to be there before."""
    wrong = [word for word, part in shown if not ui.wait(word, tries=30, **part)]
    ui.shot(name)
    if wrong:
        MISSED.append(f"{name}: {', '.join(wrong)}")
        (OUT / f"{name}.png").rename(OUT / f"{name}-missed.png")


def drag_edge(ui, before, width):
    """Drag the panel's edge from the width `before` to `width`."""
    ui.command("xdotool", "mousemove", "--window", ui.id, str(before), str(H // 2), "mousedown", "1")
    for x in (before + (width - before) // 2, width):
        ui.command("xdotool", "mousemove", "--window", ui.id, str(x), str(H // 2))
        time.sleep(0.5)
    ui.command("xdotool", "mouseup", "1")


def resume(ui, name):
    """Press Resume in the row of `name`, which stands below the lines that name it."""
    view = dict(min_x=PANEL + 10, max_y=ui.size[1] - 40)
    row = ui.wait(name, tries=30, last=True, **view)
    line = row and dict(view, min_y=row["top"] - 14, max_y=row["top"] + row["height"] + 14)
    if not row or not ui.click("Resume", tries=30, **line):
        MISSED.append(f"Resume for {name}")


def small(ui, picture, before, last, *words):
    """Start the agents `before`, then those of `last` in the smallest window. The
    `picture` there has to show `words`: of the line in sight, and of the list."""
    for name in before:
        resume(ui, name)
    ui.resize(*SMALLEST)
    for name in last:
        resume(ui, name)
    shot(ui, picture, [(word, {}) for word in words])
    ui.resize(W, H)


def draw(ui):
    panel = dict(max_x=PANEL)
    status = dict(min_x=W // 2, min_y=H - 40, last=True, tries=30)
    ui.wait("offline", tries=60, **panel)
    shot(ui, "1-panel", [("active", panel), ("offline", panel)])

    ui.key("ctrl+shift+k")
    ui.command("xdotool", "type", "--delay", "40", TYPED)
    shot(ui, "2-jump", [("barge", {}), ("harvest", {}), ("reach", {})])
    ui.key("Escape")
    ui.key("ctrl+shift+d")
    ui.command("xdotool", "type", "--delay", "40", TYPED)
    shot(ui, "3-new-pane", [("AGENTS", dict(min_x=PANEL)), ("barge", dict(min_x=PANEL))])
    ui.key("Escape", "Escape")  # the words typed, then the pane

    ui.click("Team", **status)
    small(ui, "4-team-one", [], ["harbor"], "conversation", "Resume")
    small(ui, "5-team-three", ["parcel"], ["carpet"], "signed", "Resume")
    small(ui, "6-team-six", ["market", "marble"], ["barge"], "Resuming", "Resume")
    ui.key("Escape")
    ui.click("Plans", **status)
    # A row of Plans is higher than the list there, with its Resume out of sight. So
    # all three are started before, and the box stands at its first line.
    small(ui, "7-plans-three", ["harbor", "parcel", "barge"], [], "conversation", "STOPPED")
    ui.key("Escape")

    drag_edge(ui, PANEL, NARROWEST - 40)  # it stops at its least
    shot(ui, "8-panel-narrowest", [("offline", dict(max_x=NARROWEST))])


with tempfile.TemporaryDirectory(prefix="ai-notices-") as d:
    root = Path(d)
    env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n[status_row]\noff = []\n')
    REPLIES = {
        "/health": dict(status="ok", version="0.5.6"),
        "/api/profile": served,
        "/api/agents": dict(items=[agent(name) for name in WORK]),
        "/api/status/services": dict(machines=MACHINES),
        "/api/agent-plans": dict(plans=PLANS),
        **{f"/api/agent-plans/{plan['author_id']}": plan for plan in PLANS},
        **{f"/api/agents/{name}/inspect": dict(agent(name), known=True, description="Example agent of this picture.") for name in WORK},
    }
    STARTS = {f"/api/agents/{name}/start": name for name in ANSWERS}

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.partition("?")[0]
            if path.startswith("/api/conversations") or path == "/api/stream":
                return send_json(self, 404, {})
            send_json(self, 200, REPLIES.get(path, NOTHING))

        def do_POST(self):
            self.rfile.read(int(self.headers.get("Content-Length") or 0))
            print("sent", self.path, flush=True)
            name = STARTS.get(self.path)
            if not name:
                return send_json(self, 404, {})
            if refusal := ANSWERS[name]:
                return send_json(self, 409, dict(detail=dict(code="start_refused", message=refusal)))
            send_json(self, 200, dict(ok=True, session=name, already_existed=False, ready="not_waited"))

        do_PUT = do_DELETE = do_PATCH = do_POST

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)
    leaf = dict(id="000000000003", agent=None, view="reports")
    library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002",
             tabs=[dict(id="000000000002", name="Release", focus=leaf["id"], tree=leaf)])]))
    try:
        with window_manager(env, OUT), open_window(ROOT, env, library, OUT, (W, H)) as ui:
            draw(ui)
            print("done")
    finally:
        server.shutdown()
        server.server_close()

if MISSED:
    sys.exit("missing " + "; ".join(MISSED))
