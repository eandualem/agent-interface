#!/usr/bin/env python3
"""Exercise the real Linux window in a disposable Xvfb/Xfwm desktop.

Run with dbus-run-session and xvfb-run. All library, home and tmux state is
private to this test; no session from the invoking desktop is used.
"""
import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time
import tomllib

from accepted_terms import accepted_terms
from linux_smoke import terminate_processes

ROOT = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--no-compositor", action="store_true", help="Exercise opaque captions without compositing support")
parser.add_argument("--light", action="store_true", help="Exercise the light caption palette")
args = parser.parse_args()
OUTPUT = ROOT / ("target/linux-desktop-no-compositor" if args.no_compositor else "target/linux-desktop-smoke")
if args.light:
    OUTPUT = OUTPUT.with_name(OUTPUT.name + "-light")
OUTPUT.mkdir(parents=True, exist_ok=True)


def wait_for(check, description):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(0.1)
    raise AssertionError(f"Timed out: {description}")


with tempfile.TemporaryDirectory(prefix="agent-interface-desktop-") as directory:
    root = Path(directory)
    env = {key: value for key, value in os.environ.items()
           if key != "TMUX" and not key.startswith(("BACKBONE_", "AGENT_INTERFACE_", "AGENT_BROWSER_"))}
    env.update(HOME=str(root), XDG_CONFIG_HOME=str(root / "config"),
               XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"),
               TMUX_TMPDIR=str(root / "tmux"),
               AGENT_BROWSER_SOCKET_DIR=str(root / "agent-browser"), LIBGL_ALWAYS_SOFTWARE="1")
    (root / "tmux").mkdir(mode=0o700)
    settings = root / "config/agent-interface"
    settings.mkdir(parents=True)
    theme = "light" if args.light else "dark"
    (settings / "settings.toml").write_text(f'theme = "{theme}"\n' + accepted_terms())
    library = root / "library"
    library.mkdir()

    def command(*args, check=True):
        try:
            return subprocess.run(args, env=env, text=True, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, check=check, timeout=10).stdout.strip()
        except subprocess.TimeoutExpired as error:
            raise AssertionError(f"Timed out running command: {' '.join(args)}") from error

    wm_log = (OUTPUT / "window-manager.log").open("w")
    app_log = (OUTPUT / "app.log").open("w")
    wm = subprocess.Popen(["xfwm4", "--compositor=off" if args.no_compositor else "--compositor=on", "--sm-client-disable"], env=env,
                          stdout=wm_log, stderr=subprocess.STDOUT)
    app = None
    window = None
    geometry_observations = []
    server_created = False
    try:
        wait_for(lambda: "_GTK_FRAME_EXTENTS" in command("xprop", "-root", "_NET_SUPPORTED"), "window manager ready")
        command("tmux", "-L", "desktop-smoke", "-f", "/dev/null", "new-session", "-d",
                "-s", "fixture", "-x", "120", "-y", "40",
                "printf 'Agent Interface terminal spacing\n0123456789 ABCDEFGHIJ abcdefghij\n|||||||||| iiiiiiiiii MMMMMMMMMM\n'; exec /bin/sh")
        server_created = True
        socket = command("tmux", "-L", "desktop-smoke", "display-message", "-p", "#{socket_path}")
        leaf = {"id": "000000000003", "agent": "fixture", "source_socket": socket, "cwd": str(root)}
        model = {"version": 2, "focus": False, "selected": "000000000001", "workspaces": [
            {"id": "000000000001", "name": "Ubuntu test", "selected": "000000000002", "tabs": [
                {"id": "000000000002", "name": "Terminal", "focus": leaf["id"], "tree": leaf}]}]}
        with sqlite3.connect(library / "layouts.db") as connection:
            connection.execute("CREATE TABLE terminal_layout (id INTEGER PRIMARY KEY, value TEXT)")
            connection.execute("INSERT INTO terminal_layout VALUES (1, ?)", (json.dumps(model),))
        app = subprocess.Popen([str(ROOT / "target/debug/agent-interface"), "--data-dir", str(library)],
                               env=env, stdout=app_log, stderr=subprocess.STDOUT)
        window = wait_for(lambda: command("xdotool", "search", "--onlyvisible", "--pid", str(app.pid), check=False), "app window").splitlines()[0]
        command("xdotool", "windowactivate", "--sync", window)
        time.sleep(2)  # Allow the asynchronous library and terminal connection to paint.

        def geometry():
            fields = command("xdotool", "getwindowgeometry", "--shell", window)
            result = {key: int(value) for key, value in (line.split("=", 1) for line in fields.splitlines())}
            geometry_observations.append({"time": time.monotonic(), **result})
            return result

        def state():
            return command("xprop", "-id", window, "_NET_WM_STATE")

        caption = tomllib.loads((ROOT / "crates/app/assets/design/tokens.toml").read_text())["size"]["titlebar"]

        def click_button(position_from_right):
            width = geometry()["WIDTH"]
            command("xdotool", "mousemove", "--window", window,
                    str(round(width - caption * position_from_right)), str(round(caption / 2)), "click", "1")

        def double_click_caption():
            # A caption press starts a window-manager move. Hold the button long
            # enough for that request to arrive before releasing it; an instant
            # synthetic click can leave the move grab consuming the next press.
            command("xdotool", "mousemove", "--window", window, "120", str(round(caption / 2)),
                    "mousedown", "1", "sleep", "0.1", "mouseup", "1", "sleep", "0.1",
                    "mousedown", "1", "sleep", "0.1", "mouseup", "1")

        hints = command("xprop", "-id", window, "-f", "_MOTIF_WM_HINTS", "32c", "_MOTIF_WM_HINTS")
        assert "decorations: 0x0" in hints or "2, 0, 0, 0, 0" in hints, hints
        assert f'"{theme}"' in command("xprop", "-id", window, "_GTK_THEME_VARIANT")
        initial = geometry()
        command("import", "-window", window, str(OUTPUT / "window.png"))
        click_button(1.5)
        wait_for(lambda: "_NET_WM_STATE_MAXIMIZED_HORZ" in state() and "_NET_WM_STATE_MAXIMIZED_VERT" in state(), "maximize button")
        time.sleep(0.6)  # The WM state changes before the software-rendered frame.
        command("import", "-window", window, str(OUTPUT / "maximized.png"))
        click_button(1.5)
        wait_for(lambda: "MAXIMIZED" not in state() and geometry()["WIDTH"] == initial["WIDTH"], "restore button")
        time.sleep(0.6)
        double_click_caption()
        wait_for(lambda: "_NET_WM_STATE_MAXIMIZED_HORZ" in state(), "caption double-click maximize")
        # GPUI groups successive clicks for 400 ms, even across maximization.
        time.sleep(0.6)
        double_click_caption()
        def restored_geometry():
            restored = geometry()
            return ("MAXIMIZED" not in state()
                    and restored["WIDTH"] == initial["WIDTH"]
                    and restored["HEIGHT"] == initial["HEIGHT"])

        wait_for(restored_geometry, "caption double-click restore")
        # The WM flag/configure event can precede GPUI's restored resize hit areas,
        # just as with the restore button above. Do not click the maximized frame.
        time.sleep(0.6)
        before_resize = geometry()
        command("xdotool", "mousemove", "--window", window,
                str(before_resize["WIDTH"] - 2), str(before_resize["HEIGHT"] - 2),
                "mousedown", "1", "sleep", "0.1")
        command("xdotool", "mousemove", "--window", window,
                str(before_resize["WIDTH"] + 50), str(before_resize["HEIGHT"] + 30),
                "sleep", "0.1", "mouseup", "1")
        wait_for(lambda: geometry()["WIDTH"] > before_resize["WIDTH"], "resize corner")
        click_button(2.5)
        wait_for(lambda: "_NET_WM_STATE_HIDDEN" in state(), "minimize button")
        command("xdotool", "windowactivate", "--sync", window)
        wait_for(lambda: "_NET_WM_STATE_HIDDEN" not in state(), "restore minimized window")
        click_button(0.5)
        assert app.wait(timeout=15) == 0, "close button should exit normally"
        (OUTPUT / "result.json").write_text(json.dumps({"platform": "Ubuntu X11 / Xfwm / software Mesa",
            "initial_geometry": initial, "checks": ["launch", "terminal fixture", "maximize", "restore", "caption double-click", "resize", "minimize", "close"]}, indent=2) + "\n")
        print("Linux desktop smoke passed: launch, maximize, restore, double-click, resize, minimize, close")
    except Exception:
        if window is not None and app is not None and app.poll() is None:
            try:
                command("import", "-window", window, str(OUTPUT / "failure.png"))
                (OUTPUT / "failure-state.txt").write_text(state() + "\n")
            except Exception as error:
                print(f"Could not capture failure window: {error}", file=sys.stderr)
        raise
    finally:
        try:
            (OUTPUT / "geometry.json").write_text(json.dumps(geometry_observations, indent=2) + "\n")
        except OSError as error:
            print(f"Could not retain window geometry: {error}", file=sys.stderr)
        terminate_processes(app, timeout=15)
        if server_created:
            command("tmux", "-L", "desktop-smoke", "kill-server", check=False)
        terminate_processes(wm, timeout=15)
        wm_log.close()
        app_log.close()

# Keep all native-window regressions behind the same CI entrypoint and artifact
# directory. A fresh desktop gives the enlarged onboarding case enough space.
for scale in (() if args.no_compositor or args.light else (100, 150)):
    subprocess.run([
        "xvfb-run", "-a", "-s", "-screen 0 2560x1800x24",
        "dbus-run-session", "--", sys.executable,
        str(ROOT / "scripts/test-linux-onboarding.py"),
    ], env=dict(os.environ, ONBOARDING_TEST_SCALE=str(scale)), check=True)
if not (args.no_compositor or args.light):
    subprocess.run([
        "xvfb-run", "-a", "-s", "-screen 0 1440x900x24",
        "dbus-run-session", "--", sys.executable,
        str(ROOT / "scripts/test-linux-connections.py"),
    ], check=True)

# The Access pane against fixture records, in its own fresh desktop.
if not (args.no_compositor or args.light):
    subprocess.run([
        "xvfb-run", "-a", "-s", "-screen 0 1440x900x24",
        "dbus-run-session", "--", sys.executable,
        str(ROOT / "scripts/test-linux-access.py"),
    ], check=True)

# The panel's agents tree, and a connection opening beside the focused pane.
if not (args.no_compositor or args.light):
    subprocess.run([
        "xvfb-run", "-a", "-s", "-screen 0 1440x900x24",
        "dbus-run-session", "--", sys.executable,
        str(ROOT / "scripts/test-linux-agents.py"),
    ], check=True)

# The Interactions pane following a resize, in its own fresh desktop.
if not (args.no_compositor or args.light):
    subprocess.run([
        "xvfb-run", "-a", "-s", "-screen 0 2560x1800x24",
        "dbus-run-session", "--", sys.executable,
        str(ROOT / "scripts/test-linux-interactions.py"),
    ], check=True)

# Waiting on You against the Decisions fixtures, in its own fresh desktop.
if not (args.no_compositor or args.light):
    subprocess.run([
        "xvfb-run", "-a", "-s", "-screen 0 2560x1800x24",
        "dbus-run-session", "--", sys.executable,
        str(ROOT / "scripts/test-linux-waiting.py"),
    ], check=True)

# The Responses inbox against response fixtures, in its own fresh desktop.
if not (args.no_compositor or args.light):
    subprocess.run([
        "xvfb-run", "-a", "-s", "-screen 0 2560x1800x24",
        "dbus-run-session", "--", sys.executable,
        str(ROOT / "scripts/test-linux-responses.py"),
    ], check=True)

# The Documents and Sheets lists in every state, in their own fresh desktop.
if not (args.no_compositor or args.light):
    subprocess.run([
        "xvfb-run", "-a", "-s", "-screen 0 2560x1800x24",
        "dbus-run-session", "--", sys.executable,
        str(ROOT / "scripts/test-linux-lists.py"),
    ], check=True)

# The panel's drag reordering, in its own fresh desktop.
if not (args.no_compositor or args.light):
    subprocess.run([
        "xvfb-run", "-a", "-s", "-screen 0 1440x900x24",
        "dbus-run-session", "--", sys.executable,
        str(ROOT / "scripts/test-linux-reorder.py"),
    ], check=True)
