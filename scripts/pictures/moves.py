#!/usr/bin/env python3
"""Shoot a profile's home moving to another of its machines. On its page in Settings:
the offer, the check, one that rules the move out, a start without an answer, also beside
a move that failed since, the move while the profile is open and while it is closed, its
cancellation, and both ends. Then the copies that moves left: listed, one in question, one
not surely deleted, before a disconnect, two of one kind, and on a machine that isn't the
home. In a workspace: the line above the
panes in a narrow window, an app opened in the pause, and one where the home moved
without this computer.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 moves.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run; Core is a stand-in that says what Core's own
examples say, and nothing moves. The script stops at the first step that doesn't come.
"""
import http.server, json, sys, tempfile, threading
from datetime import datetime, timedelta, timezone
from pathlib import Path

# First of all here, as first.py, which adds.py takes too, empties OUT of pictures when imported.
from first import H, NOTHING, OUT, ROOT, THEME, W
from adds import need
from linux_smoke import DEFAULT_MACHINE, DEFAULT_PROFILE, prepare_profile_env, send_json, start_unix_server, write_library
from window import open_window, window_manager

EXAMPLES = ROOT / "crates/roster/src/profiles/home_move/fixtures"
NARROW = (760, 640)
LONG = "design-studio-workstation-second-floor"
MOVE = "/api/profile/home/move"


def example(name, to="desktop", **change):
    """Core's example `name`, of a move that began on this computer just now."""
    body = json.loads((EXAMPLES / f"{name}.json").read_text())
    moving = body.get("move") or body.get("detail", {}).get("move")
    if moving:
        moving["from"]["id"] = DEFAULT_MACHINE
        moving["to"]["name"] = to
        soon = datetime.now(timezone.utc) + timedelta(minutes=6)
        for key in ("pause_ends_at", "ended_at"):
            if moving[key]:
                moving[key] = soon.strftime("%Y-%m-%dT%H:%M:00Z")
        if moving["failure"]:
            moving["failure"]["home"]["id"] = DEFAULT_MACHINE
        moving.update(change)
    return body


def with_core(draw, *, workspace, away=None):
    """`draw(ui, core)` over the app beside a Core that says what `core` holds: `replies` by
    path, `away`, the refusal of all but the move, and `held`, which lets a cancellation wait."""
    with tempfile.TemporaryDirectory(prefix="ai-moves-") as d:
        root = Path(d)
        env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
        served.update(home=True, capabilities=["home_moves_v1"], display_name="Work")
        served["machine"]["name"] = "laptop"
        other = json.loads((EXAMPLES / "home-check-request.json").read_text())["machine"]
        machines = [dict(id=DEFAULT_MACHINE, name="laptop", home=True, state="online", version="0.5.6", membership_generation="1"),
                    dict(id=other, name="desktop", home=False, state="online", version="0.5.6", membership_generation="1")]
        core = dict(away=away, held=threading.Event(), replies={
            "/health": (200, dict(healthy=True, version="0.5.6")),
            "/api/profile": (200, served),
            "/api/profile/machines": (200, dict(machines=machines)),
            "/api/peer-connections": (200, dict(local_id="local", invitations=[], connections=[], pending_reviews=0)),
            MOVE: (200, dict(move=None)),
        })

        class Provider(http.server.BaseHTTPRequestHandler):
            def answer(self, path):
                if core["away"] and not path.startswith(MOVE):
                    return send_json(self, *core["away"])
                send_json(self, *core["replies"].get(path, (200, NOTHING)))

            def do_GET(self):
                path = self.path.partition("?")[0]
                if core["away"]:
                    return self.answer(path)
                if path == "/api/stream" and "peer.connections.changed" in self.path:
                    # The app reads the connections only while this stream is open.
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.end_headers()
                    self.wfile.write(b'event: hello\ndata: {"cursor": "1"}\n\n')
                    for _ in self.rfile:  # Until the app closes it.
                        pass
                    return
                if path in ("/api/stream", "/api/profile/upgrade"):
                    return send_json(self, 404, {})
                self.answer(path)

            def do_POST(self):
                self.rfile.read(int(self.headers.get("Content-Length") or 0))
                if self.path.endswith("/cancel"):
                    core["held"].wait(300)
                self.answer("POST " + self.path if self.path == MOVE else self.path)

            def log_message(self, *_):
                pass

        class Service(Provider):
            """This computer's own service, which answers in the pause too."""

            def do_GET(self):
                offline = self.path == f"/api/profiles/{DEFAULT_PROFILE}/offline"
                send_json(self, 200 if offline else 404, dict(
                    profile_id=DEFAULT_PROFILE, machine_id=DEFAULT_MACHINE, home=served["home"], state="connected",
                    membership_generation="1", allowed=False, agents=[]))

        server = start_unix_server(socket_path, Provider)
        (root / "data/agent-interface-core").mkdir(mode=0o700, parents=True)
        service = start_unix_server(root / "data/agent-interface-core/service.sock", Service)
        library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
            dict(id="000000000001", name="Sample space", selected="", tabs=[],
                 **(dict(profile_id=DEFAULT_PROFILE) if workspace else {}))]))
        try:
            with open_window(ROOT, env, library, OUT, (W, H), log=f"app-{draw.__name__}.txt") as ui:
                draw(ui, core)
        finally:
            core["held"].set()
            for one in (server, service):
                one.shutdown()
                one.server_close()


def into_view(ui, word):
    """Scroll down until `word` shows."""
    for _ in range(12):
        if ui.find(word):
            return
        ui.scroll(W // 2, H // 2, times=3)
    sys.exit(f"stopped: {word} did not come")


def below(ui, word):
    """Press the first button under the last line of the card, which has `word`: what
    stands on a button can't be read in every theme."""
    ui.click_at(W // 2 - 155, ui.middle(need(ui.wait(word), word))[1] + 35, settle=4)


def open_page(ui, word):
    """The profile's page in Settings, at its machines, where `word` stands. Gives what
    shoots it under a name once a word shows."""
    ui.key("ctrl+comma", settle=3)
    need(ui.click("Profiles", tries=30), "Profiles")
    need(ui.click("Work", tries=20), "the profile's page")
    into_view(ui, word)
    ui.scroll(W // 2, H // 2, times=3)

    def shot(name, word):
        need(ui.wait(word, tries=20), word)
        ui.shot(name)
    return shot


def on_its_page(ui, core):
    says = core["replies"]
    shot = open_page(ui, "here")
    shot("1-offered", "here")
    says["/api/profile/home/check"] = (200, example("home-check-blocked"))
    need(ui.click("here", settle=3), "Move home here")
    shot("2-ruled-out", "longer")
    says["/api/profile/home/check"] = (200, example("home-check"))
    need(ui.click("here", settle=3), "Move home here")
    shot("3-checked", "restarts")
    says["POST " + MOVE] = (500, dict(detail=dict(code="internal", message="")))
    below(ui, "restarts")
    shot("4-start-not-known", "twice")
    says[MOVE] = (200, example("home-move-failed"))
    shot("18-start-beside-a-failed-move", "lost")
    says[MOVE] = (200, example("home-move"))
    shot("5-open", "open")
    core["away"] = (503, example("error-home-moving-pause"))
    says[MOVE] = (200, example("home-move-pause"))
    shot("6-closed", "closed")
    below(ui, "meanwhile")
    # Only the button changes.
    ui.wait("Cancelling")
    ui.shot("7-cancelling")
    core["away"] = None
    says[MOVE] = says[MOVE + "/cancel"] = (200, example("home-move-failed"))
    core["held"].set()
    shot("8-failed", "lost")
    says[MOVE] = (200, example("home-move-done", move_id="019a7e1f4c207b118a203c40d5e6f704"))
    # The other one is the home now, as this Core says once it has restarted.
    says["/api/profile"][1].update(home=False, instance_id="after-the-move")
    for machine in says["/api/profile/machines"][1]["machines"]:
        machine["home"] = not machine["home"]
    need(ui.click("Refresh", settle=4), "Refresh")
    shot("9-done", "moved")


def left_on(core, which):
    """Two copies on one of the two machines, as Core's example lists them."""
    machines = core["replies"]["/api/profile/machines"][1]["machines"]
    listed = json.loads((EXAMPLES / "machines-home-copies.json").read_text())["machines"]
    machines[which]["home_copies"] = listed[1]["home_copies"]
    core["replies"][MOVE] = (200, example("home-move-done", ended_at="2026-11-10T12:07:00Z"))
    return machines


def copies_at_home(ui, core):
    left_on(core, 1)
    said = dict(code="outcome_unknown", message="desktop didn't say whether the copy was deleted.")
    core["replies"]["/api/profile/home/copies/delete"] = (504, dict(detail=said))
    shot = open_page(ui, "Kept")
    shot("13-copies", "Finished")
    need(ui.click("Delete", settle=3), "Delete")
    shot("14-copy-in-question", "undone")
    below(ui, "stays")
    shot("15-copy-not-known", "whether")
    need(ui.click("Disconnect", settle=3), "Disconnect")
    shot("16-disconnect", "holds")


def copies_of_one_kind(ui, core):
    first, second = left_on(core, 1)[1]["home_copies"]
    second["kind"] = first["kind"]
    shot = open_page(ui, "Kept")
    shot("19-two-of-a-kind", "Kept")
    need(ui.click("Delete", settle=3), "Delete")
    shot("20-one-of-two-in-question", "undone")


def copies_elsewhere(ui, core):
    for machine in left_on(core, 0):
        machine["home"] = not machine["home"]
    core["replies"]["/api/profile"][1].update(home=False)
    shot = open_page(ui, "Kept")
    shot("17-copies-elsewhere", "Finished")


def above_the_panes(ui, core):
    need(ui.wait("Sample", tries=60), "the workspace")
    core["away"] = (503, example("error-home-moving-pause", LONG))
    ui.resize(*NARROW)
    need(ui.wait("moving", tries=60), "the line above the panes")
    ui.shot("10-line-narrow")


def opened_in_the_pause(ui, core):
    need(ui.wait("moving", tries=60), "the page of the pause")
    ui.shot("11-opened-in-the-pause")


def moved_without_it(ui, core):
    need(ui.wait("follow", tries=60), "the page that names the new home")
    ui.shot("12-home-elsewhere")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="ai-moves-wm-") as d:
        env, *_ = prepare_profile_env(Path(d))
        with window_manager(env, OUT):
            with_core(on_its_page, workspace=False)
            with_core(copies_at_home, workspace=False)
            with_core(copies_of_one_kind, workspace=False)
            with_core(copies_elsewhere, workspace=False)
            with_core(above_the_panes, workspace=True)
            with_core(opened_in_the_pause, workspace=True, away=(503, example("error-home-moving-pause")))
            with_core(moved_without_it, workspace=True, away=(409, example("error-home-moved")))
            print("done")
