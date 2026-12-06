#!/usr/bin/env python3
"""Draw the Responses inbox in a disposable Xvfb desktop.

Serves a fixture provider with answers in Agent Backbone's response shape:
one with text blocks and the plan item it belongs to, a corrected answer,
a long question and one older answer in Markdown. Checks each state by its
words: the Unread list beside an empty reader, a response open with its
question, blocks and what follows, pinning, archiving with Undo, All, the
long question shown whole, the Archived list with Restore, and the bar, the
content and the footer on one column in a wide window. Screenshots
stay under target/linux-desktop-smoke/responses for comparing with the
design board.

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
OUTPUT = prepare_output(ROOT / "target/linux-desktop-smoke/responses", clear_pngs=True)
NOW = time.time()


def stamp(hours_ago):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(NOW - hours_ago * 3600))


def response(id, agent, hours_ago, question, answer, action, chain=None, superseded_by=None,
             blocks=None, part_of=None):
    return dict(
        id=id, author_name=agent, author_id=f"id-{agent}", agent_name=agent,
        created_at=stamp(hours_ago), conversation_id=chain or id,
        response=dict(question=question, answer=answer, action=action),
        superseded_by=superseded_by, blocks=blocks or [], part_of=part_of)


LONG = ("Before the release goes out, can you check every place the old storage path is still "
        "read, say which of them would break if the migration ran tonight, and whether any of "
        "them belong to a tool we no longer ship, so I know what to keep and what to remove "
        "before we tag it?")
NIGHTLY = "It covers **formatting**, the linter and the tests.\n\n- Formatting\n- Linting\n- Tests"
RESPONSES = [
    response(12, "builder", 1, "Is the rollout safe to resume tonight?",
             "The rollout is safe to resume.", "Resume it after the evening backup.",
             blocks=[
                 dict(kind="lead", text="Yes. The rollout is safe to resume after the evening backup."),
                 dict(kind="heading", text="What was checked"),
                 dict(kind="paragraph", text="Every host finished its health check and no alert fired in the last day."),
                 dict(kind="table", header=["Host group", "State", "Checked"],
                      rows=[["Edge", "Healthy", "2 hours ago"], ["Storage", "Healthy", "3 hours ago"]]),
                 dict(kind="list", ordered=True, items=["Wait for the backup", "Resume the rollout"]),
                 dict(kind="code", language="sh", text="rollout resume --after backup"),
             ],
             part_of=dict(kind="plan_node", title="Ship the rollout", author_id="id-builder",
                          node_id="rollout")),
    response(11, "writer", 3, "Which guide pages still mention the old installer?",
             "Two pages do, after a correction: the quick start and the upgrade guide.",
             "Update both pages in one change.", chain=4),
    response(9, "orchestrator", 5, LONG,
             "Three places still read it; none would break tonight.",
             "Remove the two in tools we no longer ship."),
    # An older answer in Markdown, served as the one paragraph every plain answer is.
    response(8, "orchestrator", 30, "What does the nightly check cover?", NIGHTLY,
             "Nothing to change.", blocks=[dict(kind="paragraph", text=NIGHTLY)]),
    response(4, "writer", 50, "Which guide pages still mention the old installer?",
             "Only the quick start.", "Update the quick start.", superseded_by=11),
]


def wait_for(check, label):
    return wait_until(check, label, seconds=40)


with tempfile.TemporaryDirectory(prefix="responses-smoke-") as directory:
    root = Path(directory)
    env, served, socket_path = prepare_profile_env(root, include_xdg_cache=False)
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
            elif path == "/api/responses":
                body = dict(items=RESPONSES, has_more=False, next_before_id=None)
            elif path.startswith("/api/conversations"):
                status, body = 404, {}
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

            def key(name):
                command("xdotool", "key", "--clearmodifiers", name)

            def shows(phrase, label):
                # OCR's case is unsure at the start of a line.
                wait_for(lambda: phrase.lower() in text().lower(), label)
                checks.append(label)

            def gone(phrase, label):
                wait_for(lambda: phrase.lower() not in text().lower(), label)
                checks.append(label)

            def shot(name):
                time.sleep(0.4)
                command("import", "-window", window, str(OUTPUT / f"{name}.png"))

            click("Responses")
            shows("Unread and pinned only", "Unread: the list note")
            shows("rollout safe to resume", "Unread: a question in the list")
            shows("Pick a response on the left", "Reader: nothing open")
            shows("scroll separately", "Footer: the note")
            gone("Only the quick start", "List: a corrected answer is its chain once")
            move(10, 10)
            shot("responses-unread")
            # Wider than the views" column, the bar, the content and the footer
            # still start and end on the same two edges.
            def resize(width):
                command("xdotool", "windowsize", "--sync", window, str(width), "1100")
                time.sleep(0.6)

            one_column(words, lambda: resize(WIDE), ["Responses", "Unread", "sessions"], ["separately"])
            checks.append("Wide: the bar, the content and the footer share one column")
            shot("responses-wide")
            resize(1440)
            click("rollout")
            shows("YOU ASKED", "Reader: the question")
            shows("Answered by builder", "Reader: who answered")
            shows("reading now", "List: the open response")
            shows("safe to resume after the evening backup", "Reader: the lead")
            shows("What was checked", "Reader: a heading")
            shows("Host group", "Reader: a table")
            shows("rollout resume", "Reader: code")
            shows("Part of Ship the rollout", "Reader: the plan it belongs to")
            shows("WHAT FOLLOWS", "Reader: what follows")
            move(10, 10)
            shot("responses-open")
            key("p")
            shows("PINNED", "Pin: the pinned group")
            shows("UNREAD", "Pin: the unread group")
            shot("responses-pinned")
            key("e")
            shows("Archived “Is the rollout safe", "Archive: the Undo note")
            shows("Answered by writer", "Archive: the next response opens")
            # The group label alone: the Unread note says "pinned" too.
            wait_for(lambda: find("PINNED") is None, "Archive: unpinned")
            checks.append("Archive: unpinned")
            shot("responses-archived-note")
            key("ctrl+z")
            shows("Answered by builder", "Undo: the response is back and open")
            click("All")
            shows("Every response that is not archived", "All: the list note")
            shows("nightly check", "All: a read response")
            click("nightly")
            shows("covers formatting", "Reader: an older answer in Markdown is drawn as Markdown")
            click("Before")
            shows("Show all of it", "Reader: a long question is clamped")
            click("Show")
            shows("Show less", "Reader: the long question whole")
            shot("responses-all-long")
            key("e")
            click("Archived")
            shows("Archived responses stay here", "Archived: the list note")
            click("Before")
            shows("Restore", "Archived: Restore")
            shot("responses-archived")
            click("Restore")
            shows("Nothing is archived", "Restore: the Archived list empties")
            command("xdotool", "key", "--clearmodifiers", "ctrl+shift+q")
            assert app.wait(timeout=15) == 0, "application quit failed"
            (OUTPUT / "result.json").write_text(json.dumps(dict(checks=checks), indent=2))
            print("Linux responses smoke passed")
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
