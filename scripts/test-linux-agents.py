#!/usr/bin/env python3
"""Capture the agents tree in the panel and the new pane, and a connection.

A stand-in profile serves agents on three machines: this one, another online
and another offline. One agent has two running reviews, a browser and two
swarms. The check captures the panel's tree folded and open, then clicks a
connection row and captures Connections opened beside the focused pane. Last,
in a tab whose pane is empty, it searches the new pane for a connection, then
opens that agent with the right arrow, moves to a swarm member and attaches
it with Enter.

Run under xvfb-run + dbus-run-session as a normal user. Uses no live provider,
real home, credentials or tmux server. The captures land in
target/linux-desktop-smoke/agents/, for a reader to look at.
"""
import csv
import http.server
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time
import tomllib

from linux_smoke import (
    DEFAULT_MACHINE as HERE,
    DEFAULT_PROFILE as PROFILE,
    ROOT,
    kill_profile_tmux,
    prepare_output,
    prepare_profile_env,
    run_command,
    send_json,
    start_unix_server,
    terminate_processes,
    wait_for,
    write_library,
)

OUTPUT = prepare_output(ROOT / "target/linux-desktop-smoke/agents")
STUDIO = "9a8b7c6d5e4f3a2b"
BUILD_BOX = "1c2d3e4f5a6b7c8d"
PEERS = ROOT / "crates/roster/src/profiles/peers/fixtures"


TOKENS = tomllib.loads((ROOT / "crates/app/assets/design/tokens.toml").read_text())


def token(group, name):
    # A size from the design tokens, so the layout below follows them.
    return TOKENS[group][name]


def agent(name, state, machine=HERE):
    return dict(name=name, session=name, state=state,
                machine=dict(id=machine, name={HERE: "laptop", STUDIO: "studio", BUILD_BOX: "build-box"}[machine]))


AGENTS = [
    # The service lists runs only while some agent reports background work.
    dict(agent("lead", "busy"), background=dict(running=2, queued=0, processes=0)),
    agent("detach-coordinator", "busy"),
    agent("detach-coder", "idle", STUDIO),
    agent("gate-coder", "idle"),
    agent("gate-reviewer", "idle"),
    agent("helper", "busy"),
    agent("quiet", "idle"),
    # A name long enough that its counts give way: whole, never cut.
    agent("a-rather-long-agent-name", "idle"),
    agent("wide-coder", "busy"),
    agent("wide-reviewer", "idle"),
    agent("tester", "idle", STUDIO),
    agent("away", "offline", BUILD_BOX),
]
SWARMS = [
    dict(name="detach", status="active", initiator="lead", coordinator="detach-coordinator",
         members=["detach-coordinator", "detach-coder"]),
    dict(name="gate", status="active", initiator="lead", coordinator="gate-coder",
         members=["gate-coder", "gate-reviewer"]),
    dict(name="wide", status="active", initiator="a-rather-long-agent-name", coordinator="wide-coder",
         members=["wide-coder", "wide-reviewer"]),
]
MACHINES = [
    dict(id=HERE, name="laptop", home=True, state="online"),
    dict(id=STUDIO, name="studio", home=False, state="online"),
    dict(id=BUILD_BOX, name="build-box", home=False, state="offline", last_seen="2026-11-27T08:00:00Z"),
]


def review(number, model):
    return dict(run_id=f"0193a1b2c3d47e5f8a9b0c1d2e3f4a6{number}", agent_id=None, agent="lead",
                kind="review", label=f"Review round {number}", state="running", waiting_on=None,
                queued_at="2026-11-27T08:00:00Z", started_at="2026-11-27T08:01:00Z",
                finished_at=None, exit_code=None, session=None, progress=None,
                review=dict(runtime="claude", model=model, effort="high", base="develop", head="4f1c2b9"))


RUNS = [review(1, "fixture-model-a"), review(2, "fixture-model-b")]


# A Unix socket path is short: keep the profile's socket near the root.
with tempfile.TemporaryDirectory(prefix="agents-smoke-", dir="/tmp") as directory:
    root = Path(directory)
    env, served, socket_path = prepare_profile_env(
        root,
        profile_id=PROFILE,
        machine_id=HERE,
        extra_strip_prefixes=("AGENT_BROWSER_",),
    )
    # lead's browser: an agent-browser session named as it is, whose daemon
    # is this script, on a page at github.com.
    browsers = root / "agent-browser"
    browsers.mkdir()
    (browsers / "lead.pid").write_text(str(os.getpid()))
    (browsers / "lead.target").write_text(json.dumps(dict(targetId="FIXTURE", url="https://github.com/example/repo")))
    (browsers / "a-rather-long-agent-name.pid").write_text(str(os.getpid()))
    (browsers / "a-rather-long-agent-name.target").write_text(json.dumps(dict(targetId="WIDE", url="https://example.com/")))
    env["AGENT_BROWSER_SOCKET_DIR"] = str(browsers)
    overview = json.loads((PEERS / "peer-overview.json").read_text())

    stopping = threading.Event()

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.split("?", 1)[0]
            status = 200
            if path == "/api/stream" and "peer.connections" in self.path:
                # Connections reads its records only while this stream is
                # open: say hello, then keep it alive until the check ends.
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                try:
                    self.wfile.write(b'event: hello\ndata: {"cursor": "0"}\n\n')
                    self.wfile.flush()
                    while not stopping.wait(10):
                        self.wfile.write(b": alive\n\n")
                        self.wfile.flush()
                except OSError:
                    pass
                return
            if path == "/health":
                # The version check the app makes before each connection.
                body = dict(status="ok", version="0.2.0")
            elif path == "/api/profile":
                body = served
            elif path == "/api/agents":
                body = dict(items=AGENTS)
            elif path == "/api/swarms":
                body = dict(items=SWARMS)
            elif path == "/api/status/services":
                body = dict(machines=MACHINES)
            elif path == "/api/runs":
                body = dict(items=RUNS)
            elif path == "/api/peer-connections":
                body = overview
            elif path == "/api/peer-connections/reviews":
                body = json.loads((PEERS / "peer-reviews.json").read_text())
            elif path.startswith("/api/peer-connections/") and path.endswith("/history"):
                body = json.loads((PEERS / "peer-history.json").read_text())
            elif path.startswith(("/api/stream", "/api/peer-connections", "/api/conversations")):
                status, body = 404, {}
            else:
                body = dict(items=[], has_more=False, next_cursor=None)
            send_json(self, status, body)

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)
    # One workspace whose only pane is the Tags view: no shell starts, and
    # Connections has to open beside it.
    leaf = dict(id="000000000003", agent=None, view="tags")
    # A second tab whose only pane is empty: the new pane.
    chooser = dict(id="000000000005", agent=None, empty=True)
    model = dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=PROFILE, selected="000000000002", tabs=[
            dict(id="000000000002", name="Fixture tab", focus=leaf["id"], tree=leaf),
            dict(id="000000000004", name="Chooser", focus=chooser["id"], tree=chooser)])])
    library = write_library(root, model)

    def command(*args, check=True):
        return run_command(env, *args, check=check)

    profile_tmux = ["tmux", "-f", "/dev/null", "-S", str(root / "tmux/profile.sock")]
    app = wm = window = None
    with (OUTPUT / "app.txt").open("w") as app_log, (OUTPUT / "wm.txt").open("w") as wm_log:
        try:
            # The new pane lists the agents with a session on the profile's
            # own, private tmux server, which the cleanup below ends.
            for name in ("lead", "detach-coordinator", "quiet"):
                subprocess.run([*profile_tmux, "new-session", "-d", "-s", name, "sleep 600"],
                               env=env, check=True, timeout=15)
            wm = subprocess.Popen(["xfwm4", "--compositor=on", "--sm-client-disable"],
                                  env=env, stdout=wm_log, stderr=subprocess.STDOUT)
            wait_for(lambda: "_GTK_FRAME_EXTENTS" in command("xprop", "-root", "_NET_SUPPORTED"), "window manager")
            app = subprocess.Popen([str(ROOT / "target/debug/agent-interface"), "--data-dir", str(library)],
                                   env=env, stdout=app_log, stderr=subprocess.STDOUT)
            window = wait_for(lambda: command("xdotool", "search", "--onlyvisible", "--pid", str(app.pid), check=False),
                              "app window").splitlines()[0]
            command("xdotool", "windowactivate", "--sync", window)
            command("xdotool", "windowsize", "--sync", window, "1280", "880")
            time.sleep(0.6)

            def read():
                assert app.poll() is None, "application exited"
                command("import", "-window", window, str(OUTPUT / "current.png"))
                tsv = command("tesseract", str(OUTPUT / "current.png"), "stdout", "--psm", "11", "tsv")
                (OUTPUT / "current.tsv").write_text(tsv)
                return [word for word in csv.DictReader(io.StringIO(tsv), delimiter="\t")
                        if (word.get("text") or "").strip()]

            def found(text):
                words = [word for word in read()
                         if word["text"].strip().lstrip("‘’'\"“”").rstrip(".,:;") == text]
                return sorted(words, key=lambda word: (int(word["top"]), int(word["left"])))

            def find(text):
                words = found(text)
                return words[0] if words else None

            def press(x, y):
                command("xdotool", "mousemove", "--window", window, str(x), str(y))
                time.sleep(0.2)
                command("xdotool", "click", "1")

            def click(text):
                word = wait_for(lambda: find(text), text)
                press(int(word["left"]) + int(word["width"]) // 2, int(word["top"]) + int(word["height"]) // 2)

            def capture(name):
                command("xdotool", "mousemove", "--window", window, "640", "5")
                time.sleep(0.5)
                command("import", "-window", window, str(OUTPUT / f"{name}.png"))

            # Folded: one list, no machine sections, no row for the offline
            # agent on another machine with nothing under it, nothing under
            # lead shown.
            heading = wait_for(lambda: find("AGENTS"), "the agents section")
            wait_for(lambda: find("lead"), "lead's row")
            wait_for(lambda: find("quiet"), "an idle agent here")
            wait_for(lambda: find("tester"), "an agent on another machine")
            assert not find("away"), "an offline agent on another machine is still listed"
            assert not find("online"), "a machine section header is still drawn"
            assert not find("fixture-model-a") and not find("coordinator"), "a folded agent shows its children"
            capture("tree-folded")

            # Only the chevron folds. It is the last thing on the row, so its
            # middle is the panel's right edge less the rows' margin, the
            # row's padding and half a button. The panel's left is found from
            # its AGENTS label, which follows the section's padding and arrow.
            panel_left = int(heading["left"]) - (token("space", "s10") + token("size", "icon")
                                                 + token("space", "s4"))
            panel_right = panel_left + token("size", "panel_width")
            chevron_x = round(panel_right - token("space", "s8") - token("space", "s10")
                              - token("size", "icon_button") / 2)

            def chevron(name):
                # The section grows upward as rows open under an agent, so
                # the row is read again before each press, from the panel's
                # words only.
                row = wait_for(lambda: next((word for word in found(name)
                                             if int(word["left"]) < panel_right), None), f"{name}'s row")
                return chevron_x, int(row["top"]) + int(row["height"]) // 2

            press(*chevron("lead"))
            # Reviews, the browser by its host, and members by short name.
            wait_for(lambda: find("fixture-model-a"), "lead's running reviews")
            wait_for(lambda: find("github.com"), "lead's browser by its host")
            wait_for(lambda: find("coordinator"), "a swarm member by its short name")
            assert not find("detach-coordinator"), "a member shows its whole name"
            # The list holds nine rows and scrolls; the first swarm is in view.
            wait_for(lambda: find("detach"), "the first swarm")
            capture("tree-open")
            press(*chevron("lead"))
            # Only lead's own fold hides all of these at once; folding the
            # detach swarm alone would hide only its members.
            under_lead = {"coordinator", "github.com", "detach", "fixture-model-a"}
            wait_for(lambda: not under_lead & {word["text"].strip().rstrip(".,:;") for word in read()},
                     "lead folded again")
            capture("tree-refolded")

            # A connection row opens Connections beside the Tags pane, in
            # this tab, on that peer.
            click("Example")
            # The peer's name in a pane, right of the panel, not its row there.
            wait_for(lambda: any(int(word["left"]) > int(heading["left"]) + 300
                                 for word in found("Example")), "Connections opened on the peer")
            assert find("Tags") or find("TAGS"), "the Tags pane was replaced"
            capture("connections-beside")

            # The new pane, right of the panel: one prompt over one list.
            click("Chooser")

            def in_pane(text):
                return next((word for word in found(text) if int(word["left"]) > panel_right), None)

            # Its first screen: a terminal, the workspace views, then the
            # agents, read once the profile's team is.
            wait_for(lambda: in_pane("WORKSPACE"), "the new pane's first screen")
            wait_for(lambda: in_pane("lead"), "lead's row in the new pane")
            wait_for(lambda: in_pane("inside"), "the new pane's hint bar")
            # Connections answer a search and are no rows of the first screen.
            assert not in_pane("CONNECTIONS"), "the first screen lists the connections"
            # Its members are not top-level rows: nothing in the pane holds
            # "coordinator" while lead is folded, whole or split.
            assert not any("coordinator" in word["text"] for word in read()
                           if int(word["left"]) > panel_right), "a swarm member is a top-level row"
            # Keys go to the prompt. Text searches everything at once: a
            # connection answers by its name, under a heading of its kind,
            # and the first screen's groups give way.
            field = wait_for(lambda: in_pane("Type"), "the new pane's prompt")
            press(int(field["left"]) + int(field["width"]) // 2, int(field["top"]) + int(field["height"]) // 2)
            command("xdotool", "type", "--delay", "60", "peer")
            wait_for(lambda: in_pane("CONNECTIONS"), "a connection answering the prompt")
            assert not in_pane("WORKSPACE"), "the first screen stayed under a search"
            capture("new-pane-search")
            # Escape empties the prompt, with the first row chosen again:
            # the terminal. The five workspace views follow it, then lead,
            # which works and so is the first agent. The prompt is empty, so
            # the right arrow unfolds it.
            command("xdotool", "key", "Escape")
            wait_for(lambda: in_pane("WORKSPACE"), "the first screen after Escape")
            for _ in range(6):
                command("xdotool", "key", "Down")
                time.sleep(0.2)
            command("xdotool", "key", "Right")
            wait_for(lambda: in_pane("coordinator"), "a swarm member under lead by its short name")
            capture("new-pane-open")
            # Under lead: two reviews with no view here, which the arrows
            # skip, then its browser, the detach swarm and its coordinator.
            for _ in range(3):
                command("xdotool", "key", "Down")
                time.sleep(0.3)
            # The member is chosen: its row says what Enter does.
            member = wait_for(lambda: in_pane("coordinator"), "the swarm member's row")

            def chosen():
                return any(abs(int(word["top"]) - int(member["top"])) < int(member["height"])
                           for word in found("attach") if int(word["left"]) > panel_right)

            wait_for(chosen, "the swarm member chosen, saying attach here")
            command("xdotool", "key", "Return")

            def attached():
                clients = command(*profile_tmux, "list-clients", "-F", "#{session_name}", check=False)
                return "detach-coordinator" in clients.split()

            wait_for(attached, "Enter attaching the swarm member here")
            capture("new-pane-attached")
            (OUTPUT / "result.json").write_text(json.dumps(dict(checks=[
                "one list across machines", "offline remote agent hidden", "folded hides children",
                "chevron opens reviews, browser host and short member names", "chevron folds again",
                "connection row opens Connections beside the focused pane",
                "new pane: text searches every kind at once",
                "new pane: right arrow opens an agent to its swarm members",
                "new pane: Enter on a member attaches it"]), indent=2))
        finally:
            terminate_processes(app, wm)
            kill_profile_tmux(root, env)
            stopping.set()
            server.shutdown()
            server.server_close()
print(f"Agents captures are in {OUTPUT}")
