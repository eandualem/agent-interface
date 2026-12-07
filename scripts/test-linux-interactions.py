#!/usr/bin/env python3
"""Check that the Interactions view follows a window resize in a disposable
Xvfb desktop, with no input after the resize.

Run under xvfb-run + dbus-run-session as a normal user. Uses no live provider,
real home, credentials or tmux server: the one profile it serves has no
interactions. The captures land in target/linux-desktop-smoke/interactions/.
"""
import csv
import http.server
import io
from pathlib import Path
import subprocess
import tempfile
import time

from linux_smoke import (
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

OUTPUT = prepare_output(ROOT / "target/linux-desktop-smoke/interactions")


# A Unix socket path is short: keep the profile's socket near the root.
with tempfile.TemporaryDirectory(prefix="interactions-smoke-", dir="/tmp") as directory:
    root = Path(directory)
    env, served, socket_path = prepare_profile_env(root, profile_id=PROFILE)

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.split("?", 1)[0]
            if path == "/health":
                # The version check the app makes before each connection.
                body = dict(status="ok", version="0.3.0")
            elif path == "/api/profile":
                body = served
            else:
                body = dict(items=[], has_more=False, next_cursor=None)
            send_json(self, 200, body)

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)
    # One workspace whose only pane is empty: the new pane, which opens
    # Interactions once its name is typed.
    leaf = dict(id="000000000003", agent=None, empty=True)
    model = dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=PROFILE, selected="000000000002", tabs=[
            dict(id="000000000002", name="Fixture tab", focus=leaf["id"], tree=leaf)])])
    library = write_library(root, model)

    def command(*args, check=True):
        return run_command(env, *args, check=check)

    app = wm = window = None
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
            command("xdotool", "windowsize", "--sync", window, "1280", "880")
            # The size is set before the window has drawn at it.
            time.sleep(0.6)

            def read():
                assert app.poll() is None, "application exited"
                command("import", "-window", window, str(OUTPUT / "current.png"))
                # Controls are sparse text, not a scanned page.
                tsv = command("tesseract", str(OUTPUT / "current.png"), "stdout", "--psm", "11", "tsv")
                (OUTPUT / "current.tsv").write_text(tsv)
                return [word for word in csv.DictReader(io.StringIO(tsv), delimiter="\t")
                        if (word.get("text") or "").strip()]

            def find(text):
                found = [word for word in read()
                         # A label can be read with a stray quote mark before it.
                         if word["text"].strip().lstrip("‘’'\"“”").rstrip(".,:;") == text]
                found.sort(key=lambda word: (int(word["top"]), int(word["left"])))
                return found[0] if found else None

            # The footer's note depends on the pane's width. A resize must
            # show the note for the new width with no further input: a redraw
            # asked for while the window draws gets no frame of its own. The
            # window is captured at fixed times after each resize, well within
            # the view's 20 s refresh, and read afterwards, so a slow reading
            # cannot stretch the wait.
            # A key while the pane is still settling can be lost, so type
            # again until the history's footer shows. The chooser's own
            # description also says Recorded, so the footer counts only once
            # the chooser's prompt is gone.
            def click(word):
                command("xdotool", "mousemove", "--window", window,
                        str(int(word["left"]) + int(word["width"]) // 2),
                        str(int(word["top"]) + int(word["height"]) // 2))
                time.sleep(0.2)
                command("xdotool", "click", "1")
                time.sleep(0.5)

            def footer():
                words = read()
                texts = {word["text"].strip().rstrip(".,:;&") for word in words}
                return "Recorded" in texts and "choose" not in texts

            for attempt in range(4):
                if footer():
                    break
                try:
                    # The prompt is found by its hint, which shows while it
                    # is empty; after a first try it already takes the keys.
                    # Escape empties what that try left, the text names one
                    # view, and Enter opens it.
                    hint = find("Type")
                    if hint:
                        click(hint)
                    command("xdotool", "key", "Escape")
                    command("xdotool", "type", "--delay", "60", "interactions")
                    # The row names its group; the heading's small capitals
                    # are not read reliably.
                    wait_for(lambda: find("Monitoring"), "the view answering the prompt", 30)
                    command("xdotool", "key", "Return")
                    wait_for(footer, "the Interactions footer", 30)
                    break
                except AssertionError:
                    if attempt == 3:
                        raise
            command("xdotool", "mousemove", "--window", window, "5", "5")
            # From the top left corner the widest step stays on the screen.
            command("xdotool", "windowmove", "--sync", window, "0", "0")
            steps = (("2000", "causes"), ("1000", "communication"), ("2000", "causes"))
            for step, (size, note) in enumerate(steps):
                command("xdotool", "windowsize", "--sync", window, size, "880")
                shots = []
                for n in range(4):
                    time.sleep(1)
                    shot = OUTPUT / f"footer-{step}-{size}-{n}.png"
                    command("import", "-window", window, str(shot))
                    shots.append(shot)
                def shows(shot):
                    tsv = command("tesseract", str(shot), "stdout", "--psm", "11", "tsv")
                    return any((word.get("text") or "").strip().rstrip(".,:;") == note
                               for word in csv.DictReader(io.StringIO(tsv), delimiter="\t"))
                assert any(shows(shot) for shot in shots), (
                    f"the footer did not follow a resize to {size} px within 4 s")
        finally:
            terminate_processes(app, wm)
            kill_profile_tmux(root, env)
            server.shutdown()
            server.server_close()
print(f"Interactions captures are in {OUTPUT}")
