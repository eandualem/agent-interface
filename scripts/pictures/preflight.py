#!/usr/bin/env python3
"""Shoot what a new member of an agent's swarms gets, at the end of its Swarm
access, under Xvfb: before it is asked for, while Core tries the tools, three
answers, the last of them once the setting has changed, and in a narrow pane.
Each picture has the whole card in sight.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 preflight.py ROOT OUT - [THEME] [WIDTH HEIGHT]
The answers are the fixtures that the tests read. A word or a request that does
not come ends the run with exit code 1. HOME, XDG and tmux are private to this
run; the service is a stand-in.
"""
import http.server, json, sys, tempfile, threading, time
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
if len(sys.argv) < 3:
    sys.exit(__doc__)
ROOT, OUT = Path(sys.argv[1]), Path(sys.argv[2])
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()
from linux_smoke import DEFAULT_MACHINE, prepare_profile_env, send_json, start_unix_server, write_library
from window import READINGS, open_window, window_manager

NARROW = 900  # a window whose pane is too narrow for the list beside the agent
PANEL = 280  # right of the navigation panel
LABELS = 170  # the column of a card's labels
SWITCH = 36  # a switch's width
PROFILES = ROOT / "crates/roster/src/profiles"
HERE = dict(id=DEFAULT_MACHINE, name="laptop")


def fixture(path):
    return json.loads((PROFILES / path).read_text())


RECORD = fixture("access/fixtures/agent-access-swarm-access.json")
LEAD = f"/api/agents/{RECORD['name']}"
# The one folder is the one the answers speak of.
RECORD.update(consequences={name: "What it may do." for name in RECORD["capabilities"]},
              swarm_access=dict(development_access=False, grants=[
                  dict(kind="folder", entry="folder", machine=HERE["id"], machine_name=HERE["name"], path="/work/handbook",
                       access="read", external_read_only=False)]))
# What Core answers, press by press; the first waits for the picture of the check.
AWAY, NO_COMMAND, USUAL = (fixture(f"swarm_preflight/fixtures/swarm-preflight{kind}.json") for kind in ("-away", "-no-command", ""))
TRIED = [AWAY, NO_COMMAND, USUAL]
asked, shot, changed = threading.Event(), threading.Event(), threading.Event()


def listed():
    """The agent as the list has it, from its own record."""
    same = ("mode", "live_mode", "mode_pending_until_restart", "unsandboxed_skip_prompts", "execution_access", "target_scope", "capabilities")
    return dict(name=RECORD["name"], registration_id=RECORD["restart_context"]["registration_id"], configured=True, runtime="claude",
                model=None, role="main", superior=None, tags=[], repo="example/app", dir="/work/lead", machine=HERE, state="idle",
                online=True, state_since=time.time() - 300, access_schema_version=RECORD["schema_version"],
                access_revision=RECORD["revision"], **{key: RECORD[key] for key in same})


def answer(path):
    if path == "/health":
        return dict(status="ok", version="0.5.5")
    if path == "/api/agents":
        return dict(items=[listed()])
    if path == LEAD + "/access":
        return RECORD
    if path == "/api/status/services":
        return dict(machines=[dict(HERE, home=True, state="online")])
    return dict(items=[], has_more=False, next_cursor=None, requests=[], runs=[], browsers=[], sign_ins=[], total=0)


def see(ui, *wanted, down=False, **part):
    """Where each of `wanted` stands in that part of the window ("a|b": either
    word) once all are drawn, scrolled to the end each time if `down`. One that
    does not come ends the run."""
    part = dict(min_x=PANEL, max_y=ui.size[1] - 40) | part
    found = {}

    def read():
        found.clear()
        if down:
            ui.scroll(ui.size[0] - 26, ui.size[1] // 2, times=12)
        for reading in READINGS:
            for word in ui.words(**part, reading=reading):
                for name in wanted:
                    if name not in found and any(ui.matches(word, one) for one in name.split("|")):
                        found[name] = word
            if len(found) == len(wanted):
                return True

    if not ui.poll(read, 30):
        sys.exit("missing " + ", ".join(name for name in wanted if name not in found))
    return [found[name] for name in wanted]


def came(event, what):
    if not event.wait(10):
        sys.exit(f"missing {what}")
    event.clear()


with tempfile.TemporaryDirectory(prefix="ai-preflight-") as d:
    root = Path(d)
    env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n[status_row]\noff = []\n')
    served["capabilities"] = ["swarm_access_v1", "swarm_preflight_v1"]

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.partition("?")[0]
            if path == LEAD + "/swarm-preflight":
                tried = TRIED.pop(0)
                asked.set()
                if tried is AWAY:
                    shot.wait(20)
                return send_json(self, 200, tried)
            if path.startswith("/api/conversations") or path == "/api/stream":
                return send_json(self, 404, {})
            send_json(self, 200, served if path == "/api/profile" else answer(path))

        def do_PUT(self):
            sent = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)) or "{}")
            if self.path != LEAD + "/swarm-access" or sent["expected_revision"] != RECORD["revision"]:
                return send_json(self, 404, {})
            revision = sent.pop("expected_revision") + 1
            RECORD.update(revision=revision, swarm_access=sent, restart_context=dict(RECORD["restart_context"], access_revision=revision))
            send_json(self, 200, RECORD)
            changed.set()

        def do_POST(self):
            send_json(self, 404, {})

        do_DELETE = do_PATCH = do_POST

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)
    leaf = dict(id="000000000003", agent=None)
    library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002",
             tabs=[dict(id="000000000002", name="Release", focus=leaf["id"], tree=leaf)])]))
    try:
        with window_manager(env, OUT), open_window(ROOT, env, library, OUT, (W, H)) as ui:
            def press(found):
                ui.click_on(found, settle=0)

            press(*see(ui, "Access", min_x=W // 2, min_y=H - 40, max_y=H))
            # Chosen by hand, the agent is what a narrow pane shows, not the list.
            press(*see(ui, RECORD["name"], max_x=PANEL + 200))
            label, = see(ui, "Swarm", min_x=PANEL + 200, max_x=PANEL + 620)
            press(label)
            labels = dict(min_x=label["left"] - 10, max_x=label["left"] + LABELS)
            left = label["left"] + LABELS
            lower = dict(min_x=left, min_y=H // 2)  # where the answer is, once scrolled to the end

            check, = see(ui, "Check", down=True, **lower)
            ui.shot("1-not-asked", rest=False)

            press(check)
            came(asked, "the first check")
            see(ui, "Trying", **lower)
            ui.shot("2-checking", rest=False)
            shot.set()

            # Each has words that the one before it lacks, one of them in its last row.
            again = see(ui, "again", "answer", "own", down=True, **lower)[0]
            ui.shot("4-machine-away", rest=False)

            press(again)
            came(asked, "the second check")
            again = see(ui, "again", "Turn", "Internet", down=True, **lower)[0]
            ui.shot("5-no-command", rest=False)

            press(again)
            came(asked, "the third check")
            again = see(ui, "again", "older", "Internet", down=True, **lower)[0]
            see(ui, "Swarm", **labels)  # the card's first row is in sight too
            ui.shot("3-answer", rest=False)

            # The switch ends where the button's words do, but for their padding.
            line, = see(ui, "Development", min_x=left, max_x=left + 230)
            switch = again["left"] + again["width"] + 6 - SWITCH // 2, ui.middle(line)[1]
            ui.click_at(*switch, settle=0)
            came(changed, "the change of the setting")
            see(ui, "Before", **lower)
            ui.shot("6-setting-changed", rest=False)

            # As it was, the answer holds again.
            ui.click_at(*switch, settle=0)
            came(changed, "the change back")
            ui.resize(NARROW, H)
            see(ui, "older", "Internet", "now|ago", down=True, min_y=H // 3)
            see(ui, "Swarm", max_x=PANEL + 200)
            ui.shot("7-narrow", rest=False)
            print("done")
    finally:
        server.shutdown()
        server.server_close()
