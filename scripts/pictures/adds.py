#!/usr/bin/env python3
"""Shoot Add agent in Settings on a computer that can't sandbox an agent yet: the
form with what is missing, the page after Core refused its start with nothing
missing and with three things, the form that Try again brings back, and the restart
of the service, while Start and Try again wait. Then, where nothing is missing, the
form with a name that an agent on another machine has.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 adds.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run; Core is a stand-in that refuses every
start, and nothing it names is ever run. The folder is chosen in the system's own
dialog, so this needs `xdg-desktop-portal-gtk`. The window is wide while the script
reads and clicks, and has the size asked for in the pictures. The script stops at the
first step that doesn't come.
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
# Another machine of the profile, which has an agent of the name the form makes.
BUILD_BOX = "7a1d3c5e9b2f4680"


def adds(draw, name=None, other=None):
    """`draw` over the page of a served profile in Settings, with Add agent's form open
    and its folder chosen. With `other` the profile has a second machine in that state,
    with an agent of the form's name, and the picture is `name`."""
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
        machines = [dict(id=DEFAULT_MACHINE, name="laptop", home=True, state="online")]
        agents = []
        if other:
            machines.append(dict(id=BUILD_BOX, name="build-box", home=False, state=other))
            agents.append(dict(name="website", runtime="claude", state="idle", machine=dict(id=BUILD_BOX, name="build-box")))
            answers(READY)
        replies = {
            "/health": dict(healthy=True, version="0.5.5"),
            "/api/profile": served,
            "/api/profile/machines": dict(machines=machines),
            "/api/agents": dict(NOTHING, items=agents),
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

                filled(ui, root / "website")
                if other:
                    draw(ui, name)
                else:
                    draw(ui, answers, behind, reason)
        finally:
            server.shutdown()
            server.server_close()


def need(found, what):
    """Stop where a step doesn't come: every picture after it would show something else."""
    if not found:
        sys.exit(f"stopped: {what} did not come")
    return found


def down(ui):
    ui.scroll(ui.size[0] // 2, ui.size[1] // 2, times=40)


def beside(ui, word):
    """Press the orange button left of `word`: what stands on it can't be read."""
    x, y = ui.middle(found := need(ui.wait(word, last=True), word))
    ui.click_at(x - found["width"] // 2 - 65, y, settle=5)


def start(ui, said):
    """Start the agent, by the keys, or by its button where they aren't in the form. The
    first line under the title of the page that comes has the word `said`."""
    ui.key("ctrl+Return")
    if not ui.poll(lambda: ui.find(said), 20):
        beside(ui, "Cancel")
    need(ui.wait(said, tries=20), "the page after a refused start")


def try_again(ui, said, lines):
    """Press Try again, by where it stands under the last of the `lines` that begin with
    the one of `said`. What stands on it and on Back can't be read in every theme."""
    _, y = ui.middle(need(ui.wait(said), "the page after a refused start"))
    ui.click_at(677, y + 35 + 19 * (lines - 1), settle=5)
    need(ui.wait("Runs"), "the form after Try again")


def check_again(ui):
    # The last on the page: the help's sentence and Try again say it too, above.
    need(ui.click("again", last=True, settle=4), "Check again")
    need(ui.wait("Restart"), "Restart the service")


def restart(ui):
    need(ui.click("Restart", settle=3), "Restart the service")
    need(ui.wait("Restarting"), "the restart")


def filled(ui, folder):
    ui.key("ctrl+comma", settle=3)
    page = need(ui.click("Profiles", tries=30), "Profiles in Settings")
    need(ui.click("Work", tries=20, min_x=page["left"] + page["width"]), "the profile")
    # Its sections come one after another.
    ui.still()
    down(ui)
    # The last Add on the page: its other sections may have one.
    need(ui.click("Add", last=True, settle=3), "Add agent")
    down(ui)
    row = need(ui.wait("works", tries=20), "the form")
    need(ui.click("Choose", min_x=row["left"], settle=5), "Choose")
    # A slash opens the dialog's field for a path.
    ui.command("xdotool", "type", "--delay", "80", str(folder))
    time.sleep(2)
    ui.key("Return", settle=3)
    if not ui.find("Change"):
        ui.key("Return", settle=3)
    need(ui.wait("Change"), "the folder")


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
    need(ui.wait("Copy"), "what is missing")
    shot(ui, "1-form-missing", low=6)
    behind()
    check_again(ui)
    shot(ui, "2-form-restart", low=4)
    restart(ui)
    shot(ui, "3-form-restarting", low=4)


def page(ui, answers, behind, reason):
    answers(READY)
    reason[0] = ORDINARY
    start(ui, "running")
    shot(ui, "4-refused-nothing-missing", low=40)
    try_again(ui, "running", 1)
    answers(THREE)
    reason[0] = NO_SANDBOX
    start(ui, "cannot")
    need(ui.wait("Copy"), "what is missing")
    shot(ui, "5-refused", low=40)
    behind()
    check_again(ui)
    shot(ui, "6-refused-restart", low=40)
    try_again(ui, "cannot", 2)
    shot(ui, "7-form-back", low=4)
    start(ui, "cannot")
    restart(ui)
    shot(ui, "8-refused-restarting", low=40)


def named(ui, name):
    """The line under Name. Nothing is missing, so the form is all there is."""
    need(ui.wait("has", tries=20), "who has the name")
    shot(ui, name, low=5)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="ai-adds-wm-") as d:
        env, *_ = prepare_profile_env(Path(d))
        with window_manager(env, OUT):
            adds(form)
            adds(page)
            adds(named, "9-name-elsewhere", "online")
            adds(named, "10-name-elsewhere-offline", "offline")
            print("done")
