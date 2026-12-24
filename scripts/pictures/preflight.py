#!/usr/bin/env python3
"""Shoot an agent's Swarm access under Xvfb. First how it stands in its running
swarms, with a line in each state: open, on the closed row, and both where there
is little room. Then, while no swarm runs, what a new member gets, at the end of
the card: before it is asked for, while Core tries the tools, three answers, the
last of them once the setting has changed, in a narrow pane, and where a line of
it has the least room. The two with the least room show the end of the card, the
others all of it.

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

NARROW = 900  # a window that leaves Access too narrow for the list beside the agent
LITTLE = 1020  # one that leaves it just wide enough, so a line of the answer has the least room
SMALLEST = 640  # the smallest a window gets
TOP = 100  # the title of Access pulled up as far as it goes stands above this: the panes begin near 50
SIDEBAR = 280  # what is left of it is the navigation panel's
# Access is lifted over the panes, centred beside the navigation panel. All in it
# is found from its title, which stands TITLE from its left and top edges.
TITLE = 21, 24
WIDTH, LIST = 1000, 256  # as wide as it opens, and its list of agents
LABELS = 170  # the column of a card's labels
SWITCH = 70  # from its right edge to the middle of a card's switch
PROFILES = ROOT / "crates/roster/src/profiles"
HERE = dict(id=DEFAULT_MACHINE, name="laptop")


def fixture(path):
    return json.loads((PROFILES / path).read_text())


RECORD = fixture("access/fixtures/agent-access-swarm-access.json")
LEAD = f"/api/agents/{RECORD['name']}"
# What the usual answer says that members have, or lack, from Swarm access.
FOLDER = dict(kind="folder", entry="folder", machine=HERE["id"], machine_name=HERE["name"], path="/Users/alice/work/docs",
              access="read", external_read_only=False)
REPOSITORY = dict(kind="repository", repo="example/tracker", access="read_issues")
RECORD.update(consequences={name: "What it may do." for name in RECORD["capabilities"]},
              # A swarm in each state, until their pictures are taken: with the folder alone, so the whole card is in sight.
              swarm_access=dict(development_access=False, swarms=fixture("access/fixtures/swarm-states.json"), grants=[FOLDER]))
# What Core answers, press by press; the first waits for the picture of the check.
AWAY, NO_COMMAND, USUAL = (fixture(f"swarm_preflight/fixtures/swarm-preflight{kind}.json") for kind in ("-away", "-no-command", ""))
TRIED = [AWAY, NO_COMMAND, USUAL]
asked, shot, changed, ended = (threading.Event() for _ in range(4))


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


def see(ui, *wanted, down=None, **part):
    """Where each of `wanted` stands in that part of the window ("a|b": either
    word) once all are drawn, with what lies at x = `down` scrolled to its end
    each time. One that does not come ends the run."""
    part = dict(min_x=SIDEBAR, max_y=ui.size[1] - 40) | part
    found = {}

    def read():
        found.clear()
        if down:
            ui.scroll(down, ui.size[1] // 2, times=12)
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
    served["capabilities"] = ["swarm_access_v1", "swarm_access_running_v1", "swarm_preflight_v1"]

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
            if path == LEAD + "/access" and not RECORD["swarm_access"]["swarms"]:
                ended.set()

        def do_PUT(self):
            sent = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)) or "{}")
            if self.path != LEAD + "/swarm-access" or sent["expected_revision"] != RECORD["revision"]:
                return send_json(self, 404, {})
            revision = sent.pop("expected_revision") + 1
            sent["swarms"] = RECORD["swarm_access"]["swarms"]  # Core's to say, never sent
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

            def title(**part):
                """The left and top edge of Access."""
                found, = see(ui, "Access", **part)
                return found["left"] - TITLE[0], ui.middle(found)[1] - TITLE[1]

            press(*see(ui, "Access", min_x=W // 2, min_y=H - 40, max_y=H))
            # It opens too low for the whole card: its corner is pulled up to the window's top.
            edge, top = title()
            ui.command("xdotool", "mousemove", "--window", ui.id, str(edge + 5), str(top + 5), "mousedown", "1")
            ui.command("xdotool", "mousemove", "--window", ui.id, str(edge + 5), str(top // 2))
            ui.command("xdotool", "mousemove", "--window", ui.id, str(edge + 5), "5", "mouseup", "1")
            edge, _ = title(max_y=TOP)
            # Chosen by hand, the agent is what a narrow Access shows, not the list.
            press(*see(ui, RECORD["name"], min_x=edge, max_x=edge + LIST))
            label, = see(ui, "Swarm", min_x=edge + LIST, max_x=edge + LIST + 200)
            labels = dict(min_x=label["left"] - 10, max_x=label["left"] + LABELS)
            left = label["left"] + LABELS
            # Where the lines and the answer are, once scrolled to the end.
            lower = dict(min_x=left, max_x=edge + WIDTH, min_y=H * 2 // 5)
            beside = label["left"] - 28  # between the list and the cards, where nothing answers the pointer

            # The warning is what the closed row says first, before what is set.
            see(ui, "Revocation", min_x=left, max_x=edge + WIDTH)
            ui.shot("10-closed", rest=False)

            press(label)
            see(ui, "Running", "Revocation", "Waiting", "Check", down=beside, **lower)
            label, = see(ui, "Swarm", **labels)  # its first row is in sight too
            ui.shot("9-each-state", rest=False)

            press(label)
            ui.resize(SMALLEST, H)
            edge, _ = title(max_y=TOP)
            see(ui, "Revocation", min_x=edge)
            ui.shot("12-closed-stacked", rest=False)

            ui.resize(LITTLE, H)
            edge, _ = title(max_y=TOP)
            press(*see(ui, "Swarm", min_x=edge + LIST, max_x=edge + LIST + 200))
            see(ui, "Running", "Revocation", "Waiting", "Check", down=edge + LIST + 14, min_x=edge + LIST)
            ui.shot("11-each-state-little-room", rest=False)

            # None runs any more: the lines go with the next read, which the app makes by itself.
            RECORD["swarm_access"] = dict(RECORD["swarm_access"], swarms=[], grants=[FOLDER, REPOSITORY])
            came(ended, "a read of the lines")
            ui.resize(W, H)
            if not ui.poll(lambda: not ui.find("Running", min_x=left), 30):
                sys.exit("missing the end of the lines")
            edge, _ = title(max_y=TOP)

            check, = see(ui, "Check", down=beside, **lower)
            ui.shot("1-not-asked", rest=False)

            press(check)
            came(asked, "the first check")
            see(ui, "Trying", **lower)
            ui.shot("2-checking", rest=False)
            shot.set()

            # Each has words that the one before it lacks, one of them in its last row.
            again = see(ui, "again", "answer", "own", down=beside, **lower)[0]
            ui.shot("4-machine-away", rest=False)

            press(again)
            came(asked, "the second check")
            again = see(ui, "again", "something_newer", "Internet", down=beside, **lower)[0]
            ui.shot("5-no-command", rest=False)

            press(again)
            came(asked, "the third check")
            see(ui, "there", "Internet", down=beside, **lower)
            see(ui, "Swarm", **labels)  # the card's first row is in sight too
            ui.shot("3-answer", rest=False)

            line, = see(ui, "Development", min_x=left, max_x=left + 230)
            switch = edge + WIDTH - SWITCH, ui.middle(line)[1]
            ui.click_at(*switch, settle=0)
            came(changed, "the change of the setting")
            see(ui, "Before", **lower)
            ui.shot("6-setting-changed", rest=False)

            # As it was, the answer holds again.
            ui.click_at(*switch, settle=0)
            came(changed, "the change back")
            ui.resize(NARROW, H)
            edge, _ = title(max_y=TOP)
            see(ui, "there", "Internet", "now|ago", down=edge + 12, min_x=edge, min_y=lower["min_y"])
            see(ui, "Swarm", min_x=edge, max_x=edge + 200)
            ui.shot("7-narrow", rest=False)

            ui.resize(LITTLE, H)
            edge, _ = title(max_y=TOP)
            see(ui, "again", "there", "Internet", down=edge + LIST + 14, min_x=edge + LIST)
            ui.shot("8-little-room", rest=False)
            print("done")
    finally:
        server.shutdown()
        server.server_close()
