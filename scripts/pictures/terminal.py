#!/usr/bin/env python3
"""Shoot what Claude Code and Codex draw in a terminal that is not on the ground
they take it for: a light theme gets the screens they drew for a dark one, a
dark theme those for a light one. The grid has to make their text readable.
Then each with Control held over the address on it.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 terminal.py ROOT OUT VIEW [THEME] [WIDTH HEIGHT]
VIEW: - for these, or change:terminal for one of them over a change of theme (change.py).
The screens were recorded with `tmux capture-pane -e` (screens/NAME-GROUND.ansi)
and are played by `cat` in a pane. HOME, XDG and tmux are private to this run;
the service is a stand-in. A screen that does not show up fails the run.
"""
import http.server, json, shlex, subprocess, sys, tempfile
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
if len(sys.argv) < 4 or sys.argv[3] not in ("-", "change:terminal"):
    sys.exit(__doc__)
ROOT, OUT, CHANGE = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3] == "change:terminal"
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()
from linux_smoke import prepare_profile_env, send_json, start_unix_server, write_library
from change import over_a_change
from window import open_window, window_manager

SCREENS, THEMES = Path(__file__).parent / "screens", ROOT / "crates/app/assets/themes"
KIND = THEME if THEME in ("dark", "light") else json.loads((THEMES / f"{THEME}.json").read_text())["extends"]
# Over a change of theme every run plays the same screen: what the program coloured
# itself is then the same in both pictures of a theme, and only the app can differ.
OTHER = "dark" if CHANGE else {"dark": "light", "light": "dark"}[KIND]
NOTHING = dict(items=[], has_more=False, next_cursor=None, requests=[], runs=[], browsers=[], sign_ins=[], total=0)


def play(program, name):
    """Save the picture `name` of `program`'s screen, or those over a change of theme.
    Returns what went wrong."""
    with tempfile.TemporaryDirectory(prefix="ai-terminal-") as d:
        root = Path(d)
        env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
        # The socket that the profile names: the app opens no session of another one in its workspace.
        own = str(root / "tmux/profile.sock")

        def tmux(*args, check=True):
            subprocess.run(["tmux", "-S", own, "-f", "/dev/null", *args], env=env, capture_output=True, timeout=10, check=check)

        class Provider(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                path = self.path.partition("?")[0]
                if path.startswith("/api/conversations") or path == "/api/stream":
                    return send_json(self, 404, {})
                send_json(self, 200, {"/health": dict(status="ok", version="0.5.9"), "/api/profile": served}.get(path, NOTHING))

            def log_message(self, *_):
                pass

        # Without the cursor: where the program had it is not in the recording.
        screen = shlex.quote(str(SCREENS / f"{program}-{OTHER}.ansi"))
        tmux("new-session", "-d", "-s", program, "-x", "120", "-y", "48", f"printf '\\033[?25l'; cat {screen}; exec sleep 100000")
        server = start_unix_server(socket_path, Provider)
        pane = dict(id="000000000003", agent=program, source_socket=own, cwd=str(root))
        library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
            dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002",
                 tabs=[dict(id="000000000002", name=program, focus=pane["id"], tree=pane)])]))
        try:
            with window_manager(env, OUT), open_window(ROOT, env, library, OUT, (W, H), log=f"{name}.txt") as ui:
                found = ui.wait("counter", tries=60, min_x=270)
                if CHANGE and found:
                    return over_a_change(ui, root, THEME)
                ui.still()
                ui.shot(name)
                # The address that a click would open is underlined while Control is held.
                ui.command("xdotool", "keydown", "ctrl")
                address = ui.hover("https://example.com/notes", min_x=270)
                ui.shot(f"{name}-address", rest=False)
                ui.command("xdotool", "keyup", "ctrl")
                # The bar that finds text, with the place it shows.
                ui.command("xdotool", "key", "ctrl+shift+f")
                ui.command("xdotool", "type", "count")
                ui.still()
                ui.shot(f"{name}-find", rest=False)
                return None if found and address else f"missing the screen of {program} or its address"
        finally:
            server.shutdown()
            server.server_close()
            tmux("kill-server", check=False)


# Claude Code's screen has the theme's own sixteen colours besides the program's.
WRONG = [wrong for name in (("claude",) if CHANGE else ("claude", "codex")) if (wrong := play(name, name))]
print("done")
if WRONG:
    sys.exit("; ".join(WRONG))
