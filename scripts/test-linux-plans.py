#!/usr/bin/env python3
"""Draw agent plans in Plans in a disposable Xvfb desktop.

Serves a fixture provider with Agent Backbone's protocol fixtures for agent
plans: the fleet, one agent's plan read whole and none for the other. Checks
each level by its words: the fleet with every agent's direction and who waits
on whom, an agent's plan, a direction opened into its work, a work item into
its steps, a step on now said to be worked on only while the roster says its
agent runs, the finished direction looked back on and read with its work, a wait on
another agent followed to that agent's plan, Escape going out one level at a
time, the agents without a plan, a failed read keeping the plans last read,
the empty fleet, and the bar, the path, the plans and the legend on one column
in a wide window.
Screenshots stay under target/linux-desktop-smoke/plans for comparing with
the design boards.

Run under xvfb-run + dbus-run-session as a normal user, on a screen wider
than 2100. Uses no live provider, real home, credentials or tmux server.
"""
import csv
import http.server
import io
import json
from pathlib import Path
import subprocess
import tempfile
import time

from linux_smoke import (
    ROOT,
    WIDE,
    one_column,
    prepare_output,
    prepare_profile_env,
    run_command,
    send_json,
    start_unix_server,
    wait_for as wait_until,
    write_library,
)

# Under the desktop check's folder, which CI keeps when a check fails.
OUTPUT = prepare_output(ROOT / "target/linux-desktop-smoke/plans", clear_pngs=True)
FIXTURES = ROOT / "crates/roster/src/views/fixtures"
FLEET = json.loads((FIXTURES / "agent-plans.json").read_text())
PLAN = json.loads((FIXTURES / "agent-plan.json").read_text())
NODE = json.loads((FIXTURES / "agent-plan-node.json").read_text())


def wait_for(check, label):
    return wait_until(check, label, seconds=40)


with tempfile.TemporaryDirectory(prefix="plans-smoke-") as directory:
    root = Path(directory)
    env, served, socket_path = prepare_profile_env(root, include_xdg_cache=False)
    # What the roster says "builder" does: its plan marks one step as on now.
    state = dict(plans="full", builder="idle")
    requests = []

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            path, _, _ = self.path.partition("?")
            status = 200
            if path == "/health":
                body = dict(status="ok", version="0.2.0")
            elif path == "/api/profile":
                body = served
            elif path == "/api/agent-plans" and state["plans"] == "full":
                body = FLEET
            elif path == "/api/agent-plans" and state["plans"] == "empty":
                body = dict(plans=[])
            elif path == f"/api/agent-plans/{PLAN['author_id']}" and state["plans"] == "full":
                body = PLAN
            elif path == "/api/agents":
                body = dict(items=[
                    dict(name=name, runtime="claude", state=state["builder"] if name == "builder" else "idle")
                    for name in ("builder", "packager", "tester")])
            elif path == f"/api/agent-plans/{NODE['author_id']}/nodes/{NODE['node']['node_id']}":
                body = NODE
            elif path.startswith("/api/agent-plans") or path.startswith("/api/conversations"):
                status, body = 404, dict(detail="Not Found")
            else:
                body = dict(items=[], has_more=False, next_cursor=None)
            send_json(self, status, body)

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)
    leaf = dict(id="000000000003", agent=None, view="reports")
    model = dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002", tabs=[
            dict(id="000000000002", name="Fixture tab", focus=leaf["id"], tree=leaf)])])
    library = write_library(root, model)

    def command(*args, check=True):
        return run_command(env, *args, check=check, ocr_timeout=15)

    app = wm = window = None
    checks = []
    with (OUTPUT / "app.txt").open("w") as app_log, (OUTPUT / "wm.txt").open("w") as wm_log:
        try:
            wm = subprocess.Popen(["xfwm4", "--compositor=on", "--sm-client-disable"],
                                  env=env, stdout=wm_log, stderr=subprocess.STDOUT)
            wait_for(lambda: "_GTK_FRAME_EXTENTS" in command("xprop", "-root", "_NET_SUPPORTED"), "window manager")
            app = subprocess.Popen([str(ROOT / "target/debug/agent-interface"), "--data-dir", str(library)],
                                   env=env, stdout=app_log, stderr=subprocess.STDOUT)
            window = wait_for(lambda: command("xdotool", "search", "--onlyvisible", "--pid", str(app.pid), check=False),
                              "app window").splitlines()[0]
            command("xdotool", "windowactivate", "--sync", window)
            command("xdotool", "windowsize", "--sync", window, "1440", "1100")

            def words():
                assert app.poll() is None, "application exited"
                command("import", "-window", window, str(OUTPUT / "current.png"))
                tsv = command("tesseract", str(OUTPUT / "current.png"), "stdout", "--psm", "11", "tsv")
                return list(csv.DictReader(io.StringIO(tsv), delimiter="\t"))

            def text():
                return " ".join((w.get("text") or "").strip() for w in words())

            def find(word, last=False):
                found = [w for w in words()
                         if (w.get("text") or "").strip().rstrip(".,:;?").lstrip("‘'\"“") == word]
                found.sort(key=lambda w: (int(w["top"]), int(w["left"])))
                return (found[-1] if last else found[0]) if found else None

            def at(word, last=False):
                found = wait_for(lambda: find(word, last), word)
                return int(found["left"]) + int(found["width"]) // 2, int(found["top"]) + int(found["height"]) // 2

            def move(x, y):
                command("xdotool", "mousemove", "--window", window, str(x), str(y))

            def click(word, last=False):
                x, y = at(word, last)
                move(x, y)
                command("xdotool", "click", "1")

            def shows(phrase, label):
                # OCR's case is unsure at the start of a line.
                wait_for(lambda: phrase.lower() in text().lower(), label)
                checks.append(label)

            def hides(phrase, label):
                wait_for(lambda: phrase.lower() not in text().lower(), label)
                checks.append(label)

            def shot(name):
                move(10, 10)
                time.sleep(0.4)
                command("import", "-window", window, str(OUTPUT / f"{name}.png"))

            def escape():
                command("xdotool", "key", "--clearmodifiers", "Escape")

            click("Plans")
            shows("side by side", "Fleet: heading")
            shows("DIRECTION NOW", "Fleet: each agent's current direction")
            shows("Signed installer", "Fleet: the work waiting on the owner")
            shows("Publish the download page", "Fleet: the other agent's work")
            shows("AFTER THIS DIRECTION", "Fleet: the direction after")
            shows("1 finished direction", "Fleet: finished directions to look back on")
            shows("BETWEEN AGENTS", "Fleet: who waits on whom")
            shows("from you", "Fleet: plan items waiting on the owner")
            shows("not on a calendar", "Legend: no dates")
            shows("All agents", "Bar: the path")
            shows("tester has not published a plan yet", "Fleet: agents without a plan are named")
            shot("fleet")
            # Wider than the views' column, the bar, the path, the plans and
            # the legend still start on the same edge.
            def resize(width):
                command("xdotool", "windowsize", "--sync", window, str(width), "1100")
                time.sleep(0.6)

            one_column(words, lambda: resize(WIDE), ["Plans", "agents", "DIRECTION", "outline"], ["Fleet"])
            checks.append("Wide: the bar, the path, the plans and the legend share one column")
            shot("fleet-wide")
            resize(1440)
            # The keyboard opens a plan: Down onto the first agent, Enter.
            command("xdotool", "key", "--clearmodifiers", "Down")
            command("xdotool", "key", "--clearmodifiers", "Return")
            shows("Where this agent is heading", "Keyboard: Enter opens an agent's plan")
            escape()
            shows("side by side", "Keyboard: Escape back to the fleet")
            click("Focus")
            shows("Where this agent is heading", "Plan: lede")
            shows("WHERE THIS IS GOING", "Plan: why")
            shows("finished direction before these", "Plan: look back")
            assert any(r.startswith(f"/api/agent-plans/{PLAN['author_id']}?limit=") for r in requests), requests
            checks.append("Plan: read whole when in focus")
            shot("plan")
            click("Release")
            shows("One direction opened", "Direction: lede")
            shows("WHY THESE, IN THIS ORDER", "Direction: why")
            shows("Release notes", "Direction: its work")
            shows("Automatic updates", "Direction: other directions stay as lines")
            shows("Issue", "Direction: its link, as a chip that says what it is")
            shot("direction")
            click("installer")
            shows("One piece of work opened", "Work: lede")
            shows("STEPS", "Work: its steps")
            # The plan marks a step as on now; only the roster says its agent runs.
            shows("The current step", "Work: a step on now is the current one while its agent is not running")
            assert "Working on this now" not in text(), "an idle agent's step reads as worked on"
            shows("agent not running", "Legend: the current mark")
            shot("work-current")
            state["builder"] = "busy"
            shows("Working on this now", "Work: the step is worked on once the roster says its agent runs")
            state["builder"] = "idle"
            shows("The current step", "Work: and the current one again once it stops")
            shows("References and the context", "Work: its references are offered")
            hides("fresh context", "Work: references stay closed until asked for")
            click("References")
            shows("fresh context", "Work: references open when chosen")
            shot("work")
            escape()
            shows("One direction opened", "Escape: out to the direction")
            escape()
            shows("Where this agent is heading", "Escape: out to the plan")
            click("Look")
            shows("Hide them", "Plan: finished directions shown")
            shot("plan-earlier")
            # A finished direction is read with its work when opened.
            click("First")
            shows("Guided setup", "Finished direction: its work, read when opened")
            shows("IN THE ORDER IT HAPPENED", "Finished direction: in the order it happened")
            shot("direction-finished")
            escape()
            shows("Where this agent is heading", "Escape: out of the finished direction")
            escape()
            shows("side by side", "Escape: out to the fleet")
            # A wait on another agent opens that agent's work.
            click("Publish")
            shows("One piece of work opened", "Fleet: a work item opens in its plan")
            shows("Waits on other work", "Work: waits on other work in words")
            shot("waits-on-agent")
            click("Fleet")
            shows("side by side", "Zoom: back to the fleet")
            # A failed read keeps the plans last read; the regular refresh reads it.
            state["plans"] = "missing"
            shows("These are the plans last read", "Failed read: the plans last read stay")
            shows("side by side", "Failed read: the fleet stays")
            shot("plans-failed")
            state["plans"] = "empty"
            shows("No agent has published a plan yet", "Empty fleet: says so")
            hides("side by side", "Empty fleet: no fleet")
            shot("plans-empty")
            command("xdotool", "key", "--clearmodifiers", "ctrl+shift+q")
            assert app.wait(timeout=15) == 0, "application quit failed"
            (OUTPUT / "result.json").write_text(json.dumps(dict(checks=checks), indent=2))
            print("Linux plans smoke passed")
        finally:
            (OUTPUT / "requests.json").write_text(json.dumps(requests, indent=2))
            if app and app.poll() is None and window:
                try:
                    command("import", "-window", window, str(OUTPUT / "current.png"))
                except subprocess.SubprocessError:
                    pass
            if app and app.poll() is None:
                app.terminate()
                app.wait(timeout=15)
            if wm and wm.poll() is None:
                wm.terminate()
                wm.wait(timeout=15)
            server.shutdown()
            server.server_close()
