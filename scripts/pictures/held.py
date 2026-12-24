#!/usr/bin/env python3
"""Shoot the agents panel's rows for agents' browsers, their preview browsers
and the signed-in ones they hold, on this machine and on others, under Xvfb: at
the panel's usual width and at its narrowest, each with the list at its top and
at its end, where the pointer rests on a swarm member's row; then with the
agents that ask folded, and as the rail, the pointer on one of them. Or a handover:
the open view of a browser and Waiting on You, from the agent that asks to the
window given back.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 held.py ROOT OUT VIEW [THEME] [WIDTH HEIGHT]
VIEW: - for the rows, or handover. HOLDS is all there is to change for another
case. HOME, XDG and tmux are private to this run; the service is a stand-in,
which answers a step of a handover as the service does and prints what it was
sent, and the browsers in the views are those of chrome.py.
"""
import http.server, json, sys, tempfile, time
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
if len(sys.argv) < 4 or sys.argv[3] not in ("-", "handover"):
    sys.exit(__doc__)
ROOT, OUT, HANDOVER = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3] == "handover"
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()
from chrome import Chrome
from linux_smoke import DEFAULT_MACHINE, prepare_profile_env, send_json, start_unix_server, write_library
from window import open_window, window_manager

USUAL, NARROWEST = 270, 140  # the panel's widths
ROW = 31  # from one row of the list to the next
HERE = dict(id=DEFAULT_MACHINE, name="laptop")
BUILD = dict(id="b" * 64, name="build-box")
LONG = dict(id="c" * 64, name="workstation-in-the-back-office")
# Each agent's machine, the browser it holds there and its open pages, which
# the app reads only of one on this machine. `preview` are the pages of its
# preview browser, by port. `handover` is where the browser's stands, `reason`
# why its agent asks, and `refuses` what its machine says to a step. `lead`
# makes it a member of the swarm its name starts with, and `busy` sets it to work.
# Those that ask come first, then the busy one. Seven rows are in sight: the
# member's and harbor's are among the last seven.
HOLDS = [
    dict(agent="atlas", on=HERE, browser="Signed-in browser", pages=["Changelog", "Release notes"], preview={42010: "Example app", 42011: ""},
         handover="asked", reason="The site wants to see that a person is there before it shows the release page."),
    # In the handover's pictures the person wants its window without being asked.
    dict(agent="harbor", on=HERE, browser="Travel bookings", pages=["Timetable"], refuses="This machine has no screen to open a window on.",
         handover=None if HANDOVER else "with_person"),
    dict(agent="moss", on=LONG, browser="Studio", busy=True),
    dict(agent="scout", on=BUILD, browser="Signed-in browser", handover="asked", reason="The sign-in needs the code from your phone."),
    # Only the rows show it: in Waiting on You two cards are enough.
    dict(agent="docs-coder", on=LONG, browser="Signed-in browser", lead="scout",
         handover=None if HANDOVER else "asked"),
]


def ago(seconds):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - seconds))


SINCE, ASKED = ago(600), ago(240)
SENT = []  # the steps of a handover the service was sent, by path


def agent(hold):
    name = hold["agent"]
    own = dict(preview_browser=preview(hold)) if "preview" in hold else {}
    return dict(name=name, registration_id="r-" + name, runtime="claude", model=None, role="main", state="busy" if hold.get("busy") else "idle", online=True,
                state_since=time.time() - 300, dir="/work/" + name, machine=hold["on"], **own)


def preview(hold, **more):
    return dict(session="_preview_" + hold["agent"], open=True, window=False, **more)


def preview_detail(hold):
    pages = [dict(id=f"PREVIEW{port}", url=f"http://127.0.0.1:{port}/", title=title) for port, title in hold["preview"].items()]
    return preview(hold, agent=hold["agent"], pages=pages)


def holder(hold):
    handover = dict(handover=dict(state=hold["handover"], since=hold.get("since", ASKED))) if hold.get("handover") else {}
    return dict(agent=hold["agent"], since=SINCE, tabs=len(hold.get("pages", [])), **handover)


def browser(n, hold):
    return dict(id=f"browser-{n}", name=hold["browser"], machine=hold["on"]["id"], machine_name=hold["on"]["name"],
                opens_at="https://example.com/", state="in_use", agents=1, holder=holder(hold))


def page(k, title):
    return dict(id=f"PAGE{k}", url=f"https://example.com/{k}", title=title)


def detail(n, hold):
    """The browser's own record: without pages and endpoint while the person
    has its window, and after that until its agent goes on."""
    runs = hold.get("runs", hold.get("handover") != "with_person")
    chrome = hold.get("chrome")
    return dict(browser=browser(n, hold), holder=dict(holder(hold), handover_reason=hold.get("reason")),
                pages=[page(k, title) for k, title in enumerate(hold.get("pages", []))] if runs else None,
                devtools=chrome.endpoint if chrome and runs else None)


def hand_over(path):
    """Take the step `path` names, and answer with the browser's record or, as
    a refusal, why not; none for any other path."""
    for n, hold in enumerate(HOLDS):
        steps = {f"/api/browsers/browser-{n}/handover": "with_person", f"/api/browsers/browser-{n}/handover/done": None}
        if path in steps and "refuses" in hold:
            return 409, dict(detail=dict(code="no_screen", message=hold["refuses"]))
        if path in steps:
            hold.update(handover=steps[path], since=ago(0), runs=False)
            return 200, detail(n, hold)
    return None


def swarm(hold):
    name = hold["agent"].partition("-")[0]
    return dict(name=name, status="developing", initiator=hold["lead"], coordinator=hold["agent"], members=[dict(name=hold["agent"])])


def answers():
    return {
        "/health": dict(status="ok", version="0.5.5"),
        "/api/agents": dict(items=[agent(hold) for hold in HOLDS]),
        "/api/swarms": dict(items=[swarm(hold) for hold in HOLDS if "lead" in hold]),
        "/api/status/services": dict(machines=[dict(machine, home=machine is HERE, state="online") for machine in (HERE, BUILD, LONG)]),
        "/api/browsers": dict(items=[browser(n, hold) for n, hold in enumerate(HOLDS)]),
        **{f"/api/browsers/browser-{n}": detail(n, hold) for n, hold in enumerate(HOLDS)},
        **{f"/api/agents/{hold['agent']}/preview-browser": preview_detail(hold) for hold in HOLDS if "preview" in hold},
    }


NOTHING = dict(items=[], has_more=False, next_cursor=None, requests=[], runs=[], browsers=[], sign_ins=[], total=0)


def in_list(ui):
    """A height inside the agents' list, once its rows are all there: pages are
    read last, once their browser's row is listed."""
    for word in ("Changelog", "Example"):
        ui.wait(word, tries=60, max_x=USUAL)
    heading = ui.wait("AGENTS", max_x=USUAL)
    return heading["top"] + 60 if heading else H * 3 // 4


def resize_panel(ui, start, end):
    """Drag the panel's right edge from `start` to `end`."""
    ui.command("xdotool", "mousemove", "--window", ui.id, str(start), str(H // 2), "mousedown", "1")
    for x in ((start + end) // 2, end):
        ui.command("xdotool", "mousemove", "--window", ui.id, str(x), str(H // 2))
        time.sleep(0.5)
    ui.command("xdotool", "mouseup", "1")


def rows(ui):
    """The panel's rows, at both widths, then folded and as the rail."""
    inside = in_list(ui)
    harbor = member = None
    for width in (USUAL, NARROWEST):
        if width != USUAL:
            resize_panel(ui, USUAL, width)
            ui.scroll(width // 2, inside, up=True)
        ui.shot(f"held-{width}")

        def hover_under(found, name):
            """The pointer on the row of the browser of the agent `found`, the
            one below it, in from the left."""
            if found:
                ui.hover_at(width - 30, ui.middle(found)[1] + ROW)
                ui.still()
                ui.shot(f"held-{width}-{name}", rest=False)
        ui.scroll(width // 2, inside)
        # Both found while their names are whole: a width moves no row up or down.
        harbor = harbor or ui.wait("harbor", max_x=width)
        member = member or ui.wait("coder", max_x=width)
        hover_under(harbor, "with-you")
        hover_under(member, "member")

    # One that asks here and one on another machine, folded: the mark that ends
    # their rows says it.
    resize_panel(ui, NARROWEST, USUAL)
    ui.scroll(USUAL // 2, inside, up=True)
    for name in ("atlas", "scout"):
        found = ui.wait(name, max_x=USUAL)
        if found:
            ui.click_at(USUAL - 25, ui.middle(found)[1])  # its fold, at the row's end
    ui.still()
    ui.shot("held-folded")

    # The rail: those that ask, the busy one and how many others.
    workspace = ui.wait("Fixture", max_x=USUAL)
    if workspace:
        ui.click_at(USUAL - 24, ui.middle(workspace)[1] + 8)
    ui.still()
    ui.shot("held-rail")
    # The marks have no words to look for, but their tips do. The agents stand
    # low in the rail, a row apart, so a row at a time from its foot meets one.
    for y in range(H - 60, H // 2, -ROW):
        ui.hover_at(42, y)
        if ui.find("asks", max_x=480, min_y=y - 40, max_y=min(y + 60, H)):
            ui.shot("held-rail-asks", rest=False)
            break
    else:
        print("missing the tip of an agent that asks")


def handover(ui):
    """A handover in the open view and in Waiting on You, step by step. Each
    step needs the one before it: a press that is not made ends the run."""
    # Each word is looked for in the part that shows it: over the whole view,
    # with the page in it, words are missed and one reading takes long. No part
    # takes in an edge of the page: it is white in the dark theme too, and one
    # row of it can hide every word. The notice is searched as far down as it
    # goes at its shortest.
    middle = (USUAL + W) // 2
    header, notice = dict(min_x=USUAL, min_y=50, max_y=80), dict(min_x=USUAL, min_y=84, max_y=198)
    resting = dict(min_x=middle - 400, max_x=middle + 400, min_y=H // 2 - 140, max_y=H // 2 + 160)
    cards = dict(min_x=middle - 490, max_x=middle + 490, min_y=H - 740, max_y=H - 420)
    status = dict(min_y=H - 40, last=True)

    def shot(name):
        ui.still()
        ui.shot(name)

    def need(made, name):
        if not made:
            sys.exit(f"stopped before {name}: the press it shows was not made")

    def press(name, x, path, **part):
        """Press the button at `x` that sends `path`, for the picture `name`.
        It is one row under what the step costs, words that are read in every
        theme, as a button's own are not."""
        costs = ui.wait("anything", tries=60, **part)
        if costs:
            ui.click_at(x, ui.middle(costs)[1] + ROW)
        need(costs and ui.poll(lambda: path in SENT, 30), name)

    def waiting_on_you(name, word):
        if ui.click("Decisions", tries=30, **status):
            ui.wait(word, tries=30, **cards)
            shot(name)
            for _ in range(2):  # a second Escape only if the first did not close it
                ui.key("Escape")
                if not ui.find("Decisions", **cards):
                    break

    # A browser whose agent has not asked, so its row comes after those of the
    # agents that ask: what it costs is read first. Its machine refuses, and the
    # page goes on under the reason.
    inside = in_list(ui)
    ui.scroll(USUAL // 2, inside)
    ui.click("Timetable", tries=60, max_x=USUAL)
    need(ui.click("Take", tries=60, **header), "1-not-asked")
    shot("1-not-asked")
    press("2-refused", USUAL + 100, "/api/browsers/browser-1/handover", **notice)
    ui.wait("screen", tries=30, **notice)
    shot("2-refused")
    # One whose agent asks, in a tab of its own.
    ui.scroll(USUAL // 2, inside, up=True)
    need(ui.click("Changelog", tries=60, max_x=USUAL), "3-asked")
    ui.wait("asks", tries=60, **notice)
    shot("3-asked")
    ui.resize(900, 480)
    shot("4-asked-low")
    ui.resize(W, H)
    waiting_on_you("5-waiting-on-you", "scout")
    press("6-with-you", USUAL + 100, "/api/browsers/browser-0/handover", **notice)
    ui.wait("finished", tries=30, **resting)
    shot("6-with-you")
    waiting_on_you("7-waiting-on-you-done", "finished")
    press("8-given-back", middle, "/api/browsers/browser-0/handover/done", **resting)
    ui.wait("Waiting", tries=30, **resting)
    shot("8-given-back")


with tempfile.TemporaryDirectory(prefix="ai-held-") as d:
    root = Path(d)
    env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
    served["capabilities"] = ["preview_browsers_v1", "browser_handover_v1"]
    chromes = []
    for hold in HOLDS if HANDOVER else []:
        if hold["on"] is HERE:
            first = page(0, hold["pages"][0])
            hold["chrome"] = Chrome(root, target=first["id"], title=first["title"], url=first["url"])
            chromes.append(hold["chrome"])

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.partition("?")[0]
            if path.startswith("/api/conversations") or path == "/api/stream":
                return send_json(self, 404, {})
            send_json(self, 200, served if path == "/api/profile" else answers().get(path, NOTHING))

        def do_POST(self):
            sent = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()
            answer = hand_over(self.path) if self.command == "POST" else None
            if answer:
                SENT.append(self.path)
                print("sent", self.path, sent, flush=True)
            send_json(self, *(answer or (404, {})))

        do_PUT = do_DELETE = do_PATCH = do_POST

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)
    leaf = dict(id="000000000003", agent=None)
    library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002",
             tabs=[dict(id="000000000002", name="Release", focus=leaf["id"], tree=leaf)])]))
    try:
        with window_manager(env, OUT), open_window(ROOT, env, library, OUT, (W, H)) as ui:
            (handover if HANDOVER else rows)(ui)
            print("done")
    finally:
        for running in (server, *chromes):
            running.shutdown()
            running.server_close()
