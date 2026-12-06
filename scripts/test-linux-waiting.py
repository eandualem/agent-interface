#!/usr/bin/env python3
"""Draw Waiting on You in a disposable Xvfb desktop.

Serves a fixture provider with Agent Backbone's protocol fixtures for the
decision queue and its history, takes the submitted answers and refuses one
as reworded. Checks each state by its words: the queue with its cards and
submit bar, an option chosen, a note, details in place, a submission with
its confirmation and refusal, the history with an answered decision open,
the empty queue, and the bar, the content and the footer on one column in a
wide window. Screenshots stay under target/linux-desktop-smoke/waiting
for comparing with the design boards.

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
OUTPUT = prepare_output(ROOT / "target/linux-desktop-smoke/waiting", clear_pngs=True)
FIXTURES = ROOT / "crates/roster/src/views/fixtures"
QUEUE = json.loads((FIXTURES / "decisions.json").read_text())["items"]
HISTORY = json.loads((FIXTURES / "decisions-history.json").read_text())
# The changelog question is reworded before its answer arrives.
REWORDED = next(d for d in QUEUE if d["question"].startswith("Who should the changelog"))


def wait_for(check, label):
    return wait_until(check, label, seconds=40)


with tempfile.TemporaryDirectory(prefix="waiting-smoke-") as directory:
    root = Path(directory)
    env, served, socket_path = prepare_profile_env(root, include_xdg_cache=False)
    state = dict(queue=list(QUEUE), submitted=[], empty=False)
    requests = []

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            path, _, query = self.path.partition("?")
            status = 200
            if path == "/health":
                body = dict(status="ok", version="0.2.0")
            elif path == "/api/profile":
                body = served
            elif path == "/api/decisions" and "state=closed" in query:
                body = HISTORY
            elif path == "/api/decisions":
                body = dict(items=[] if state["empty"] else state["queue"], older=None)
            elif path.startswith("/api/conversations"):
                status, body = 404, {}
            else:
                body = dict(items=[], has_more=False, next_cursor=None)
            send_json(self, status, body)

        def do_POST(self):
            requests.append("POST " + self.path)
            body = json.loads(self.rfile.read(int(self.headers["content-length"])))
            if self.path != "/api/decisions/answers":
                return send_json(self, 404, {})
            state["submitted"].append(body)
            results = []
            for answer in body["answers"]:
                decision = next(d for d in state["queue"] if d["decision_id"] == answer["decision_id"])
                if decision["question"] == REWORDED["question"]:
                    reworded = dict(decision, revision=decision["revision"] + 1)
                    state["queue"] = [reworded if d is decision else d for d in state["queue"]]
                    results.append(dict(result="refused", reason="revised", decision=reworded))
                    continue
                answered = dict(decision, state="answered", answer=dict(
                    revision=answer["revision"], option_id=answer.get("option_id"),
                    note=answer.get("note"), answered_at=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())))
                results.append(dict(result="accepted", decision=answered))
                state["queue"] = [d for d in state["queue"] if d is not decision]
            send_json(self, 200, dict(results=results))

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
                # OCR reads a field's edge as a quote before its first word.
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

            def shot(name):
                time.sleep(0.4)
                command("import", "-window", window, str(OUTPUT / f"{name}.png"))

            click("Waiting")
            shows("4 decisions are", "Queue: heading counts the open decisions")
            shows("Oldest first", "Queue: heading line")
            shows("Resume the paused builds tonight", "Queue: a card's question")
            shows("Recommended", "Queue: the recommended option")
            shows("say what to do instead", "Queue: the note field")
            shows("Chat with orchestrator", "Queue: a chat with the asking agent")
            shows("Nothing is sent until", "Submit bar: before any answer")
            shows("History", "Bar: Open and History")
            move(10, 10)
            shot("waiting")
            # Wider than the views" column, the bar, the content and the footer
            # still start and end on the same two edges.
            def resize(width):
                command("xdotool", "windowsize", "--sync", window, str(width), "1100")
                time.sleep(0.6)

            one_column(words, lambda: resize(WIDE), ["Waiting", "decisions", "Nothing"], ["History", "asked"])
            checks.append("Wide: the bar, the content and the footer share one column")
            shot("waiting-wide")
            resize(1440)
            # Choosing an option makes the card ready and the bar counts it.
            # A chosen option is filled with the accent, which OCR cannot
            # read: later clicks reuse where it was found.
            dx, dy = at("Developers")

            def developers():
                move(dx, dy)
                command("xdotool", "click", "1")

            developers()
            shows("Ready to send", "Card: ready to send")
            shows("1 answer ready", "Submit bar: one answer ready")
            shows("Goes to orchestrator (1)", "Submit bar: routing")
            shot("waiting-chosen")
            # Choosing it again clears it.
            developers()
            shows("Nothing is sent until", "Card: choosing again clears")
            developers()
            # Details open in place.
            click("Details")
            shows("What is happening", "Details: blocks drawn")
            shows("Unblocks", "Details: the plan item it unblocks")
            shows("Sources and context the agent had", "Details: sources")
            shot("waiting-details")
            click("Details")
            wait_for(lambda: "what is happening" not in text().lower(), "details closed")
            # A note alone is an answer.
            x, y = at("Add")
            move(x, y)
            command("xdotool", "click", "1")
            command("xdotool", "type", "--clearmodifiers", "Stop them if less than 3 GB is left")
            shows("2 answers ready", "Submit bar: a note alone counts")
            shows("orchestrator (2) and builder (1)", "Submit bar: routing counts each agent")
            shot("waiting-two")
            # The shortcut submits, even from the note just written.
            command("xdotool", "key", "--clearmodifiers", "ctrl+Return")
            shows("Sent to orchestrator", "After submit: confirmation")
            shows("them in History", "After submit: link to History")
            shows("question changed", "After submit: a reworded answer is held on its card")
            shows("Nothing is sent until", "After submit: a held answer is not ready")
            shot("waiting-sent")
            assert len(state["submitted"]) == 1 and len(state["submitted"][0]["answers"]) == 2, state["submitted"]
            checks.append("Submit: one submission with both answers")
            click("Keep")
            shows("1 answer ready", "Card: keeping the answer makes it ready again")
            click("History", last=False)
            shows("Answered", "History: heading")
            shows("You chose", "History: what was chosen")
            shows("You wrote your own", "History: a note alone")
            shows("Find a decision", "History: search")
            shows("An answer cannot be edited here", "History: footer")
            shot("history")
            click("Resume", last=True)
            shows("AS IT WAS PUT TO YOU", "History: the question as it was put")
            shows("WHAT HAPPENED NEXT", "History: the timeline")
            shows("TRACE", "History: trace closed by default")
            shows("answer reached", "History: delivery in the timeline")
            shot("history-open")
            click("TRACE")
            shows("Context the agent had", "History: trace opened")
            shot("history-trace")
            state["empty"] = True
            click("Open")
            shows("Nothing is waiting on you", "Queue: empty state")
            shot("waiting-empty")
            command("xdotool", "key", "--clearmodifiers", "ctrl+shift+q")
            assert app.wait(timeout=15) == 0, "application quit failed"
            (OUTPUT / "result.json").write_text(json.dumps(dict(checks=checks), indent=2))
            print("Linux waiting smoke passed")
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
