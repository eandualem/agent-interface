#!/usr/bin/env python3
"""Shoot Add agent in Settings on a computer that can't sandbox an agent yet: the
form with what is missing, the page after Core refused its start with nothing
missing and with three things, the form that Try again brings back, and the restart
of the service, while Start and Try again wait.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 adds.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run; Core is a stand-in that refuses every
start, and nothing it names is ever run. The folder is chosen in the system's own
dialog, so this needs `xdg-desktop-portal-gtk`. The window is wide while the script
reads and clicks, and has the size asked for in the pictures.
"""
import http.server, json, sys, tempfile, time
from pathlib import Path

# The guide's samples. First of all here, as first.py empties OUT of pictures when imported.
from first import CANNOT, H, NOTHING, OUT, PERMISSION, READY, ROOT, RUNTIMES, THEME, THREE, W, accounts
from linux_smoke import DEFAULT_MACHINE, prepare_profile_env, send_json, start_unix_server, write_library
from window import open_window, window_manager

WIDE = (1710, 1076)
ONE = dict(ready=False, missing=[PERMISSION], command=PERMISSION["command"], then="nothing")
# Why Core refuses a start: for want of a sandbox, and for something else.
NO_SANDBOX = ('The machine "laptop" cannot run an agent in its sandbox yet. Run `agent-interface sandbox check` there: '
              "it says what is missing and how to add it.")
ORDINARY = "An agent named website is already running on this machine."


def adds(draw):
    """`draw` over the page of a served profile in Settings, with Add agent's form open
    and its folder chosen."""
    with tempfile.TemporaryDirectory(prefix="ai-adds-") as d:
        root = Path(d)
        env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
        answers = lambda check: (root / "sandbox.json").write_text(json.dumps(check))
        answers(ONE)
        (root / "runtimes.json").write_text(json.dumps(RUNTIMES))
        (root / "website").mkdir()
        core = root / ".local/bin/agent-interface"
        core.write_text(core.read_text().removesuffix("exit 2\n") + f"""case "$*" in
"sandbox check --json") cat '{root}/sandbox.json'; exit 0;;
"runtimes --json") cat '{root}/runtimes.json'; exit 0;;
# Longer than its pictures take, and less than the app waits for it.
"service restart") exec sleep 100;;
esac
exit 2
""")
        machine = dict(id=DEFAULT_MACHINE, name="laptop", home=True, state="online")
        replies = {
            "/health": dict(healthy=True, version="0.5.5"),
            "/api/profile": served,
            "/api/profile/machines": dict(machines=[machine]),
            "/api/runtime-accounts": accounts(),
        }
        reason = [NO_SANDBOX]

        class Provider(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                path = self.path.partition("?")[0]
                if path == "/api/stream":
                    return send_json(self, 404, {})
                send_json(self, 200, replies.get(path, NOTHING))

            def do_POST(self):
                self.rfile.read(int(self.headers.get("Content-Length") or 0))
                starts = self.path == "/api/agents/start"
                refused = dict(detail=dict(code="conflict", message=reason[0]))
                send_json(self, 409 if starts else 404, refused if starts else {})

            def log_message(self, *_):
                pass

        server = start_unix_server(socket_path, Provider)
        library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
            dict(id="000000000001", name="Sample space", selected="", tabs=[])]))
        try:
            with open_window(ROOT, env, library, OUT, WIDE, log=f"app-{draw.__name__}.txt") as ui:
                def behind():
                    """Nothing is missing any more, but the service hasn't looked since."""
                    answers(READY)
                    replies["/health"]["cannot_confine"] = CANNOT

                return filled(ui, root / "website") and draw(ui, answers, behind, reason)
        finally:
            server.shutdown()
            server.server_close()


def down(ui):
    ui.scroll(ui.size[0] // 2, ui.size[1] // 2, times=40)


def filled(ui, folder):
    ui.key("ctrl+comma", settle=3)
    page = ui.click("Profiles", tries=30)
    if not page or not ui.click("Work", tries=20, min_x=page["left"] + page["width"]):
        return False
    ui.wait("accounts", tries=20)
    down(ui)
    # The last Add on the page: its other sections may have one.
    if not ui.click("Add", last=True, settle=3):
        return False
    down(ui)
    row = ui.wait("works", tries=20)
    if not row or not ui.click("Choose", min_x=row["left"], settle=5):
        return False
    # A slash opens the dialog's field for a path.
    ui.command("xdotool", "type", "--delay", "80", str(folder))
    time.sleep(2)
    ui.key("Return", settle=3)
    if not ui.find("Change"):
        ui.key("Return", settle=3)
    return ui.wait("Change")


def shot(ui, name, *, low=0):
    """The end of the page, and the page `low` steps above it where the window is low."""
    ui.resize(W, H)
    down(ui)
    ui.still()
    ui.shot(name)
    if H < 800 and low:
        ui.scroll(W // 2, H // 2, up=True, times=low)
        ui.shot(f"{name}-above")
    ui.resize(*WIDE)
    down(ui)


def form(ui, answers, behind, _):
    found = ui.wait("Copy")
    shot(ui, "1-form-missing", low=6)
    behind()
    found = ui.click("again", last=True, settle=4) and found
    shot(ui, "2-form-restart", low=4)
    found = ui.click("Restart", settle=3) and found
    shot(ui, "3-form-restarting", low=4)
    return found


def page(ui, answers, behind, reason):
    answers(READY)
    reason[0] = ORDINARY
    ordinary = ui.click("website", last=True, settle=5) and ui.wait("running", tries=20)
    shot(ui, "4-refused-nothing-missing", low=40)
    ordinary = ui.click("again", settle=4) and ordinary
    answers(THREE)
    reason[0] = NO_SANDBOX
    started = ordinary and ui.click("website", last=True, settle=5) and ui.wait("start", tries=20)
    shot(ui, "5-refused", low=40)
    behind()
    down(ui)
    found = ui.click("again", last=True, settle=4) and started
    shot(ui, "6-refused-restart", low=40)
    # Its only "again": there is none left in the help.
    found = ui.click("again", settle=4) and found
    shot(ui, "7-form-back", low=4)
    found = ui.click("website", last=True, settle=5) and found
    found = ui.click("Restart", settle=3) and found
    shot(ui, "8-refused-restarting", low=40)
    return found


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="ai-adds-wm-") as d:
        env, *_ = prepare_profile_env(Path(d))
        with window_manager(env, OUT):
            drawn = [adds(form), adds(page)]
            print("done")
    sys.exit(0 if all(drawn) else 1)
