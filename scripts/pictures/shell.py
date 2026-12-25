#!/usr/bin/env python3
"""Shoot the window, its tabs and agents panel, its popovers, a new tab, and
stopped agents' panes (boards 01, 17 and 18) under Xvfb.

Usage: xvfb-run -a -s "-screen 0 1800x1100x24" dbus-run-session \
         python3 shell.py ROOT OUT VIEW [THEME] [WIDTH HEIGHT]
VIEW: - for these, or change:panel for the first of them over a change of theme (change.py).
Everything (HOME, XDG, tmux) is private to this run; the provider is fake.
Panes of stopped agents show a session that ended after the pane drew it, so
its last output stays under the card. Then one agent moves to another machine
and back, with keys typed at its pane in between, and the panel lists agents on
other machines, at three widths, and with the pointer on one that is out of
reach, at the narrowest too. Panes of three of those follow: one open and
then without its connection, one refused, one that never opened. Then Settings,
an owner's plan in it, its Import menu and its theme editor. Last, Pro in its
last days, with a sign-in that waits for its one-time code.
"""
import base64, json, os, re, subprocess, sys, tempfile, time
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
ROOT, OUT = Path(sys.argv[1]), Path(sys.argv[2])
CHANGE, DIM = (sys.argv[3:4] == [view] for view in ("change:panel", "dim"))
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()
import http.server
from linux_smoke import (DEFAULT_MACHINE, prepare_profile_env, send_json, start_unix_server, write_library)
from change import over_a_change
from window import open_window, window_manager

# One clock for the runs of one draw.sh: change.py compares two of them.
NOW = float(os.environ.get("CLOCK", time.time()))
NOTHING = "No conversation is saved for it, so there is nothing to continue."

# name: (runtime, state, seconds since the state began, lines it printed)
AGENTS = {
    "product-website": ("claude", "waiting_for_human", 600, ["Which install line should the page lead with?"]),
    "agent-interface-core": ("claude", "busy", 300, ["Both swarms are up. Checking what the reviewers received before sending the briefs."]),
    "agent-interface": ("claude", "idle", 900, ["Round 2 of the promotion review is still running."]),
    "atlas": ("antigravity", "idle", 1200, ["Desktop is waiting on its second review round."]),
    "Beacon": ("antigravity", "idle", 1500, ["Verified the docs branch against live Main."]),
    "night-watch": ("codex", "idle", 400, ["Confirmed. Both candidate binaries contain the complete guidance.",
                                              "Harbor owns the live help check. Both checks remain open."]),
    "harbor": ("antigravity", "idle", 700, ["Routed the failed-resume lifecycle case to its owner and recorded it.",
                                            "Updated my plan to pair the clean preview with a read-only comparison."]),
    "agent-interface-catalog": ("codex", "offline", 5 * 3600, ["Ready to stop. The handoff is refreshed, the checkout is clean",
                                                               "and no background jobs are running."]),
    "issue-triage": ("claude", "offline", 3 * 3600, ["The independent design review is complete and queued.",
                                                               "All four scenarios are covered. No edits and no builds."]),
    "music-player": ("claude", "offline", 4 * 3600, ["The notes are in order and the branch is clean. Nothing is waiting."]),
    "claude-opus-5-5": ("claude", "idle", 2000, ["One thing is left: the second review round."]),
    "gemini-4-neon-high": ("antigravity", "idle", 2400, ["Split, Plan, or Floor."]),
    "gpt-6.3-astra": ("codex", "idle", 2600, ["No findings. Both views only read."]),
    "desktop-rev-a": ("codex", "idle", 2800, ["No findings."]),
}
STOPPED = [n for n, a in AGENTS.items() if a[1] == "offline"]
# A pane keeps an agent's page by its registration, 32 hexadecimal digits.
REGISTERED = "5" * 32
SWARMS = [dict(name="delivery-055", status="developing", initiator="agent-interface-core", coordinator="coder",
               members=[dict(name=m) for m in ("coder", "reviewer-astra", "reviewer-neon")]),
          dict(name="accounts-055", status="merging", initiator="agent-interface-core", coordinator="coordinator",
               members=[dict(name=m) for m in ("coordinator", "coder-2", "reviewer-1", "reviewer-2")])]
MEMBERS = {"coder": ("codex", "idle"), "reviewer-astra": ("codex", "idle"), "reviewer-neon": ("antigravity", "busy"),
           "coordinator": ("claude", "busy"), "coder-2": ("claude", "busy"), "reviewer-1": ("codex", "idle"), "reviewer-2": ("codex", "idle")}
# Agents on other machines, one online and one offline: a short and a long name
# on each, without and with runs of its own. The last only waits on its runs.
ONLINE, OFFLINE = dict(id="b" * 64, name="linux-build-2"), dict(id="c" * 64, name="linux-build-3")
ELSEWHERE = {
    "scout": (ONLINE, "busy", 0), "robin": (ONLINE, "busy", 3), "fern": (OFFLINE, "busy", 0), "moss": (OFFLINE, "busy", 3),
    "release-notes-and-changelog": (ONLINE, "busy", 0), "translation-memory-cleanup": (ONLINE, "busy", 3),
    "dependency-update-review": (OFFLINE, "busy", 0), "screenshot-regression-suite": (OFFLINE, "busy", 3),
    "accessibility-audit": (ONLINE, "idle", 2),
}
# What two of them show in their terminals, and how an open is answered once
# such a terminal is lost, or when there never was one.
SCREENS = {"scout": ["Running the whole suite. Two tests fail in the parser,", "both on an empty line at the end of a file."],
           "robin": ["The branch is clean and the suite passed. Nothing is waiting."]}
AWAY = (503, "machine_unreachable", "The machine is out of reach.")
REFUSALS = {"scout": AWAY, "robin": (403, "forbidden", "This terminal is not shared with you."), "fern": AWAY}
# The accounts each CLI has on the machine: (id, label, week %, session %).
# agent-interface-core runs on Personal and moves to Studio at its next start.
ACCOUNTS = {"claude": [("personal", "Personal", 78, 41), ("studio", "Studio", 22, 9), ("team", "Team", 5, 2)],
            "codex": [("work", "Work", 46, 18)], "antigravity": [("lab", "Lab", 12, 30)]}
ON = {"agent-interface": "team"}
MOVES = {"agent-interface-core": "studio"}
RUNTIMES = [("codex", "Codex"), ("claude", "Claude Code"), ("antigravity", "Antigravity"), ("opencode", "OpenCode")]

ids = iter(f"{i:012x}" for i in range(1, 4096))


def leaf(**fields):
    return dict(id=next(ids), **fields)


def split(direction, ratio, first, second):
    return dict(id=next(ids), direction=direction, ratio=ratio, first=first, second=second)


def iso(t):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(t))


def accounts_body(machine):
    quota = lambda week, session: dict(state="healthy", week_used_pct=week, week_resets_at=iso(NOW + 3 * 86400 + 7200),
                                       session_used_pct=session, session_resets_at=iso(NOW + 2 * 3600 + 900),
                                       observed_at=iso(NOW - 60), fresh=True)
    runtimes = [dict(runtime=runtime, default_account_id=items[0][0],
                     capabilities=dict(managed=True, managed_modes=["sandboxed", "unsandboxed"], sign_in=True,
                                       renew=dict(supported=False, reason=None), pin=True, quota=True, reason=None),
                     items=[dict(id=i, runtime=runtime, label=label, hint=None, is_default=k == 0, quota=quota(week, session),
                                 week_start=iso(NOW - 4 * 86400), usage_coverage="measured", usage_by_agent=[])
                            for k, (i, label, week, session) in enumerate(items)])
                for runtime, items in ACCOUNTS.items()]
    agents = []
    for name, runtime in [(n, a[0]) for n, a in AGENTS.items()] + [(n, m[0]) for n, m in MEMBERS.items()]:
        on = ON.get(name, ACCOUNTS[runtime][0][0])
        agents.append(dict(agent=name, registration_id="r-" + name, runtime=runtime, mode="sandboxed",
                           pinned_account_id=None, effective_account_id=on, next_account_id=MOVES.get(name, on),
                           pending_until_restart=name in MOVES, binding="managed"))
    return dict(schema_version=1, machine=machine, machine_name="linux-build-1", revision=1, config_revision=1,
                runtimes=runtimes, agents=agents, attention_count=0)


def tab(name, tree, focus=None, pinned=False):
    leaves = []

    def walk(node):
        if "first" in node:
            walk(node["first"]), walk(node["second"])
        else:
            leaves.append(node)
    walk(tree)
    return dict(id=next(ids), name=name, pinned=pinned, focus=(focus or leaves[0])["id"], tree=tree)


with tempfile.TemporaryDirectory(prefix="ai-shell-") as d:
    root = Path(d)
    env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
    # The stand-in service also tells the plan, for Settings › Pro, from a file, so
    # that it can change; and a sign-in, which waits for good.
    service, plan = root / ".local/bin/agent-interface", root / "plan.json"
    limits = dict(profiles=None, machines=None, connections=True)
    plan.write_text(json.dumps(dict(plan="owner", state="active", limits=limits)))
    login = dict(login_id="login-1", authorize_url="https://example.com/sign-in")
    waiting = dict(login_id="login-1", state="pending", status=None, error=None)
    service.write_text(service.read_text().removesuffix("exit 2\n") + f"""case "$*" in
"pro status --json") cat '{plan}'; exit 0;;
"pro login start --json") printf %s '{json.dumps(login)}'; exit 0;;
"pro login status --json login-1") printf %s '{json.dumps(waiting)}'; exit 0;;
esac
exit 2
""")
    # The sign-in's page opens nowhere: a browser would take the keys.
    opener = service.with_name("xdg-open")
    opener.write_text("#!/bin/sh\n")
    opener.chmod(0o755)
    profile_sock = str(root / "tmux/profile.sock")
    requests, slow = [], {"resume": 8.0}
    # The state and machine of an agent that moves, in place of its own.
    moved = {}
    # Whether the roster lists only the agents on other machines.
    elsewhere = []
    # Those of them whose state is old, as their machine is out of reach.
    stale = set()
    # The open terminals of agents on other machines, and whose are lost.
    streams, lost = {}, set()
    presence = dict(state="dnd", set_at=iso(NOW - 1800))

    def tmux(*args, sock=profile_sock, check=True):
        return subprocess.run(["tmux", "-S", sock, "-f", "/dev/null", *args], env=env, text=True,
                              capture_output=True, timeout=10, check=check).stdout.strip()

    def session(name, lines, sock=profile_sock):
        text = "\\n".join(l.replace("'", "") for l in lines)
        tmux("new-session", "-d", "-s", name, "-x", "160", "-y", "48", f"printf '\\n{text}\\n'; exec sleep 100000", sock=sock)

    def agent_item(name, runtime, state, since):
        state, machine = moved.get(name, (state, dict(id=served["machine"]["id"], name="linux-build-1")))
        if (CHANGE or DIM) and state == "busy":
            state = "idle"  # The arc of one at work turns, so no two pictures are the same.
        return dict(name=name, registration_id=REGISTERED if DIM and name == "product-website" else "r-" + name, runtime=runtime, model=None, role="main",
                    state=state, online=state != "offline", state_since=NOW - since, dir="/work/" + name,
                    machine=machine)

    def frame(**fields):
        return json.dumps(fields).encode() + b"\n"

    def lose(name):
        lost.add(name)
        streams.pop(name).write(frame(type="ended", reason="connection_lost"))

    class Provider(http.server.BaseHTTPRequestHandler):
        def stream(self, name):
            """The terminal of an agent on another machine, until the app closes it."""
            text = "\r\n".join(["", *SCREENS[name], "", "> "])
            self.wfile.write(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\n"
                             b"Upgrade: agent-interface-terminal-v1\r\n\r\n"
                             + frame(type="opened", agent=name, access="type", cols=100, rows=40)
                             + frame(type="output", data_b64=base64.b64encode(text.encode()).decode())
                             + frame(type="repaint_end"))
            streams[name] = self.wfile
            for _ in self.rfile:
                pass

        def do_GET(self):
            requests.append(self.path)
            path = self.path.partition("?")[0]
            status, body = 200, dict(items=[], has_more=False, next_cursor=None, requests=[], runs=[], browsers=[], sign_ins=[], total=0)
            if path == "/health":
                body = dict(status="ok", version="0.5.5")
            elif path == "/api/profile":
                body = served
            elif path == "/api/agents":
                items = [agent_item(n, r, s, t) for n, (r, s, t, _) in AGENTS.items()]
                items += [agent_item(n, r, s, 600) for n, (r, s) in MEMBERS.items()]
                if elsewhere:
                    items = [dict(agent_item(n, "claude", s, 600), machine=m, background=dict(running=r, queued=0),
                                  **(dict(state_source="stale") if n in stale else {}))
                             for n, (m, s, r) in ELSEWHERE.items()]
                body = dict(items=items)
            elif DIM and path == "/api/agents/product-website/inspect":
                runtime, state, since, lines = AGENTS["product-website"]
                body = dict(agent_item("product-website", runtime, state, since), known=True, tags=[], state_age_seconds=since,
                            description="Writes and keeps the product's website.", last_message=lines[0])
            elif path == "/api/status/services":
                body = dict(machines=[dict(served["machine"], name="linux-build-1", home=True, state="online"),
                                      dict(ONLINE, home=False, state="online"),
                                      dict(OFFLINE, home=False, state="offline", last_seen=iso(NOW - 2 * 3600))])
            elif path == "/api/swarms":
                body = dict(items=[] if elsewhere else SWARMS)
            elif path == "/api/runtime-accounts":
                machine = self.path.partition("machine=")[2].partition("&")[0] or DEFAULT_MACHINE
                body = accounts_body(machine)
            elif path == "/api/runtime-accounts/attention":
                body = dict(revision=1, total=0, by_machine=[])
            elif path == "/api/presence":
                body = presence
            elif path == f"/api/profile/machines/{DEFAULT_MACHINE}/runtimes":
                body = dict(schema_version=1, machine=DEFAULT_MACHINE, machine_name="linux-build-1", checked_at=None,
                            items=[dict(id=i, display_name=n, available=True, launch_supported=True, setup_supported=True,
                                        models=[], efforts=[], authentication="authenticated") for i, n in RUNTIMES]
                            + [dict(id="shell", display_name="Shell", available=True, launch_supported=True, setup_supported=False,
                                    models=[], efforts=[], authentication="not_applicable")])
            elif path.startswith("/api/conversations") or path == "/api/stream":
                status, body = 404, {}
            send_json(self, status, body)

        def do_POST(self):
            length = int(self.headers.get("Content-Length") or 0)
            sent = json.loads(self.rfile.read(length) or b"{}")
            requests.append(("POST " + self.path, sent))
            parts = self.path.strip("/").split("/")
            if len(parts) == 4 and parts[:2] == ["api", "agents"] and parts[3] == "start":
                name = parts[2]
                if name == "issue-triage" and sent.get("resume"):
                    return send_json(self, 200, dict(ok=False, session=name, name=name, reason=NOTHING))
                time.sleep(slow["resume"])
                runtime = sent.get("runtime") or AGENTS[name][0]
                session(name, ["Resumed." if sent.get("resume") else f"A new conversation in {runtime}."])
                return send_json(self, 200, dict(ok=True, session=name, name=name, runtime=runtime,
                                                 already_existed=False, ready="ready", evidence=[]))
            if self.path == "/api/terminals/open":
                name = sent.get("agent")
                if name in SCREENS and name not in lost:
                    return self.stream(name)
                status, code, message = REFUSALS.get(name, (404, "not_found", "The agent has no running session."))
                return send_json(self, status, dict(detail=dict(code=code, message=message)))
            send_json(self, 404, {})

        def do_PUT(self):
            length = int(self.headers.get("Content-Length") or 0)
            sent = json.loads(self.rfile.read(length) or b"{}")
            requests.append(("PUT " + self.path, sent))
            if self.path == "/api/presence" and sent.get("state") in ("active", "reachable", "dnd"):
                presence.update(state=sent["state"], set_at=iso(time.time()))
                return send_json(self, 200, presence)
            send_json(self, 404, {})

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)
    for name, (_, _, _, lines) in AGENTS.items():
        session(name, lines)
    shells = str(root / "tmux/shells.sock")
    for name, lines in {"home": ["~"], "git": ["$ git log --oneline -5", "48adc68 fix: say only what Core confirms"],
                        "test": ["$ cargo nextest run", "Summary 1344 tests run: 1344 passed"]}.items():
        session(name, lines, sock=shells)

    def ag(name):
        return leaf(agent=name, source_socket=profile_sock, cwd="/work/" + name)

    def sh(name):
        return leaf(agent=name, source_socket=shells, cwd=str(root))

    catalog = ag("agent-interface-catalog")
    sh_tab = tab("Review", split("right", 0.52, ag("harbor"), split("below", 0.496, split("right", 0.5, ag("night-watch"),
                                                                                     ag("issue-triage")), catalog)),
                 focus=catalog, pinned=True)
    tabs = [
        tab("Orch", split("right", 0.437, split("below", 0.848, ag("atlas"), sh("home")),
                          split("below", 0.44, split("right", 0.5, ag("Beacon"), ag("night-watch")),
                                leaf(agent=None, view="reports", view_feed="documents"))), pinned=True),
        sh_tab,
        tab("Release", split("right", 0.39, split("below", 0.845, ag("agent-interface-core"), sh("home")), ag("agent-interface")), pinned=True),
        tab("pro", split("right", 0.56, ag("product-website"), sh("git"))),
        tab("perf", split("below", 0.5, sh("test"), sh("git"))),
        tab("claude-opus-5-5", ag("claude-opus-5-5")),
        tab("claude-opus-5-5", split("right", 0.62, ag("claude-opus-5-5"), sh("home"))),
        tab("gemini-4-neon-high", ag("gemini-4-neon-high")),
        tab("Tab 81b6", sh("home")),
        tab("gpt-6.3-astra", split("right", 0.6, ag("gpt-6.3-astra"), sh("test"))),
        tab("Browser", sh("home")),
        tab("Browser", sh("home")),
        tab("release-video", sh("home")),
        tab("music-player", split("right", 0.64, ag("music-player"), sh("home"))),
        tab("desktop-rev-a", ag("desktop-rev-a")),
        tab("notes", sh("home")),
    ]
    if DIM:
        # A terminal in the focus, and beside it the page of an agent that waits.
        AGENTS["product-website"] = ("claude", "waiting_for_human", 2 * 3600 + 600, ["Which install line should the page lead with?"])
        front = ag("atlas")
        tabs.append(tab("Site", split("right", 0.5, front, leaf(
            agent=None, view="agent", view_agent="product-website", view_section="overview",
            view_registration_id=REGISTERED)), focus=front))
    model = dict(version=2, focus=False, selected="0000000000ff", workspaces=[
        dict(id="0000000000ff", name="Awesome space", profile_id=served["profile_id"], selected=(tabs[-1] if DIM else sh_tab)["id"], tabs=tabs)])
    library = write_library(root, model)

    try:
        if DIM:
            # The same window in THEME, then in one of the person's own that only dims less.
            settings = root / "config/agent-interface/settings.toml"
            own = settings.parent / "themes/at-085.json"
            own.parent.mkdir()
            own.write_text(json.dumps(dict(name="At 0.85", extends=THEME, color=dict(pane_dim=0.85))))
            middle, came = (270 + W) // 2, True
            with window_manager(env, OUT):
                for name, theme in (("1-today", THEME), ("2-at-085", "at-085")):
                    text, lines = re.subn(r"(?m)^theme = .*$", f'theme = "{theme}"', settings.read_text())
                    assert lines == 1, "one theme in the settings"
                    settings.write_text(text)
                    with open_window(ROOT, env, library, OUT, (W, H), log=f"{name}.txt") as ui:
                        came &= bool(ui.wait("Desktop", tries=60, min_x=270, max_x=middle))
                        came &= bool(ui.wait("question", tries=60, min_x=middle))
                        ui.still()
                        ui.shot(name)
            sys.exit(0 if came else "the terminal or the page did not come")
        with window_manager(env, OUT), open_window(ROOT, env, library, OUT, (W, H)) as ui:
            PANEL = 270
            upper, lower = dict(min_x=PANEL, max_y=H // 2), dict(min_x=PANEL, min_y=H // 2)
            # The stopped agents' sessions end once the two panes on screen have
            # drawn them, to the last word.
            ui.wait("builds", tries=60, **upper)
            ui.wait("running", tries=60, **lower)
            for name in STOPPED:
                tmux("kill-session", "-t", name, check=False)
            time.sleep(4)

            if CHANGE:
                came = all(ui.wait("Stopped", tries=60, **part) for part in (upper, lower))
                sys.exit(over_a_change(ui, root, THEME) if came else "the panes of the stopped agents did not come")

            def close_popover():
                ui.key("Escape", settle=1)

            def drag_edge(before, width):
                """Drag the panel's edge from the width `before` to `width`."""
                ui.command("xdotool", "mousemove", "--window", ui.id, str(before), str(H // 2), "mousedown", "1")
                for x in (before + (width - before) // 2, width):
                    ui.command("xdotool", "mousemove", "--window", ui.id, str(x), str(H // 2))
                    time.sleep(0.5)
                ui.command("xdotool", "mouseup", "1")

            def new_workspace_button():
                """The switcher strip's + (the slot after the one workspace's), from
                the window's size less any client-side shadow around it."""
                geometry = dict(line.split("=", 1) for line in
                                ui.command("xdotool", "getwindowgeometry", "--shell", ui.id).splitlines() if "=" in line)
                extents = ui.command("xprop", "-id", ui.id, "_GTK_FRAME_EXTENTS", check=False)
                left, _, top, bottom = ([int(v) for v in extents.split("=", 1)[1].split(",")]
                                        if "=" in extents else (0, 0, 0, 0))
                # Strip: 8 from the panel's left and foot, 4 inside, 32 slots 3.66 apart, 40 tall.
                return left + 8 + 4 + 32 + 4 + 16, int(geometry["HEIGHT"]) - bottom - 8 - 20

            def open_icons(column):
                """Open the icon picker from the workspace's menu. Where the grid's first
                row has the icon of that column, from the heading over it."""
                if ui.click("Awesome", max_x=PANEL):
                    if ui.click("Choose", max_x=W // 2) and (heading := ui.wait("CHOOSE", max_x=W // 2)):
                        return heading["left"] + 14 + 34 * column, heading["top"] + heading["height"] + 28
                    close_popover()
                return None

            ui.shot("17-stopped")
            # Start new opens the CLI menu of the focused (lower) stopped pane.
            if ui.click("Start", **lower):
                ui.shot("18-start-menu", rest=False)
                if ui.hover("Claude", **lower):
                    ui.shot("18-start-menu-hover", rest=False)
                ui.key("Escape", settle=1)
            # The upper stopped pane has nothing to resume: the service refuses.
            if ui.click("Resume", **upper):
                ui.shot("17-refused")
            # The lower one resumes; the provider answers after a moment.
            if ui.click("Resume", **lower, settle=0.2):
                ui.poll(lambda: ui.find("Resuming", **lower), 6)
                ui.shot("17-resuming", rest=False)
                time.sleep(slow["resume"])
                ui.poll(lambda: ui.find("Resumed", **lower), 20)
                ui.shot("17-resumed")
            # A fresh start in another CLI, from the menu.
            tmux("kill-session", "-t", "agent-interface-catalog", check=False)
            time.sleep(4)
            if ui.click("Start", **lower) and ui.click("Claude", **lower, settle=0.6):
                ui.shot("18-starting", rest=False)
                time.sleep(slow["resume"] + 3)
                ui.shot("18-started")
            # Board 01: the Release tab, then the panel with the stopped tab's mark.
            if ui.click("Release", max_x=PANEL, last=True):
                ui.shot("01-window")
                # A bordered button on a pane, as 01-window has it at rest.
                if ui.hover("Detach", min_x=PANEL, max_x=W // 2, min_y=H // 2):
                    ui.shot("01-button-hover", rest=False)
                # The moving agent's account: its card on hover, its menu on a click.
                account = ui.poll(lambda: ui.find("Personal", min_x=PANEL, last=True), 10)
                if account:
                    x, y = ui.middle(account)
                    ui.command("xdotool", "mousemove", "--window", ui.id, str(x), str(y))
                    time.sleep(2)
                    ui.shot("01-account-hover", rest=False)
                    ui.click_at(x, y)
                    ui.shot("01-account-pop")
                    close_popover()
                if ui.click("Quiet", last=True, min_x=PANEL, max_x=W // 2, min_y=H // 2):
                    ui.shot("01-pop-quiet")
                    # Reachable chosen in the picker, then the picker again, it checked.
                    ui.click("Reachable", settle=2, last=True)
                    close_popover()
                    if ui.click("Reachable", last=True):
                        ui.shot("01-pop-presence")
                    close_popover()
                if ui.click("Awesome", max_x=PANEL):
                    ui.shot("01-pop-space")
                    close_popover()
                # The icon picker with one icon chosen and the pointer on another;
                # then the number again, as the other pictures show it.
                if chosen := open_icons(1):
                    ui.click_at(*chosen)
                    if other := open_icons(3):
                        ui.hover_at(*other)
                        ui.shot("01-pop-icon", rest=False)
                        if not ui.click("Show", max_x=W // 2):
                            close_popover()
                # Jump, its third result chosen with the keys, the pointer on the fifth.
                ui.key("ctrl+shift+k")
                ui.key("Down", "Down")
                ui.hover("perf", max_x=W // 2)
                ui.shot("01-pop-jump", rest=False)
                close_popover()
                ui.click_at(*new_workspace_button())
                time.sleep(2)
                ui.shot("01-pop-new")
                close_popover()
                if ui.click("perf", max_x=PANEL, button=3, last=True):
                    ui.shot("01-pop-tab")
                    close_popover()
                # A swarm member's row; the main agents' long hyphenated names
                # read badly, and the panel does not list them all.
                if ui.click("coder", max_x=PANEL, button=3, last=True):
                    ui.shot("01-pop-agent")
                    close_popover()
                # Attach session over the tab's agent, with nothing to attach.
                ui.key("ctrl+shift+a")
                ui.command("xdotool", "type", "no-such-session")
                if ui.wait("matches", min_x=PANEL):
                    ui.shot("01-attach-no-match")
                close_popover()
                # A new tab's list, the pointer on the row between documents and code.
                ui.key("ctrl+shift+t")
                if ui.hover("sheets", min_x=PANEL):
                    ui.shot("01-new-tab-hover", rest=False)
                close_popover()
            for k, (w, h) in enumerate(((1100, 800), (760, 700)), 1):
                ui.resize(w, h)
                ui.click("Review", max_x=PANEL, last=True)
                ui.shot(f"17-narrow-{k}-{w}")
            # An agent's session ends, the agent moves, and comes home again.
            ui.resize(W, H)
            ui.click("Review", max_x=PANEL, last=True)
            ui.click_at(PANEL + (W - PANEL) // 4, H // 2)
            tmux("kill-session", "-t", "harbor", check=False)
            time.sleep(1)
            ui.command("xdotool", "type", "hello")
            ui.shot("moved-1-ended")
            here = dict(id=served["machine"]["id"], name="linux-build-1")
            for state, machine in (("offline", here), ("offline", ONLINE)):
                moved["harbor"] = (state, machine)
                time.sleep(5)
            ui.command("xdotool", "type", "hello")
            ui.shot("moved-2-between")
            moved["harbor"] = ("offline", here)
            time.sleep(5)
            session("harbor", ["Home again."])
            moved["harbor"] = ("idle", here)
            ui.poll(lambda: ui.find("Home", min_x=PANEL), 20)
            ui.shot("moved-3-home")
            # The panel's rows for agents on other machines, its edge dragged.
            elsewhere.append(True)
            ui.poll(lambda: ui.find("scout", max_x=PANEL), 20)
            ui.shot(f"machines-{PANEL}")
            fern = ui.wait("fern", max_x=PANEL)
            tag = ui.poll(lambda: ui.find("linux-build-2", max_x=PANEL), 10)
            if tag:
                ui.command("xdotool", "mousemove", "--window", ui.id, *map(str, ui.middle(tag)))
                time.sleep(2)
                ui.shot("machines-hover", rest=False)
            # The options of a faded row, which keeps its place in the list.
            if fern:
                stale.add("fern")
                time.sleep(5)
                ui.hover_at(*ui.middle(fern))
                ui.shot(f"agent-options-{PANEL}", rest=False)
                drag_edge(PANEL, 140)
                ui.hover_at(*ui.middle(fern))
                ui.shot("agent-options-140", rest=False)
                drag_edge(140, PANEL)
                stale.clear()
                time.sleep(5)
            for before, width in ((PANEL, 190), (190, 420)):
                drag_edge(before, width)
                ui.shot(f"machines-{width}")
            # Panes of those agents. A lost connection says nothing for a moment.
            panel, pane = dict(max_x=420), dict(min_x=420)
            if ui.click("scout", **panel) and ui.wait("suite", **pane):
                ui.shot("remote-open")
                lose("scout")
                time.sleep(3)
                ui.shot("remote-reconnecting")
            if ui.click("robin", **panel) and ui.wait("suite", **pane):
                lose("robin")
                time.sleep(3)
                ui.shot("remote-refused")
            if ui.click("fern", **panel, settle=3):
                ui.shot("remote-never-open")
            # Settings as it opens, on Appearance, and the plan. Then its editor with a
            # copy of the theme, every colour the same, scrolled to where the numbers are.
            ui.key("ctrl+comma", settle=3)
            ui.shot("settings")
            pages = dict(min_x=PANEL, max_x=W // 2)
            if ui.click("Pro", **pages):
                ui.wait("licence", min_x=PANEL)
                ui.shot("settings-plan")
                ui.click("Appearance", **pages)
            header = dict(min_x=W // 2, max_y=H // 2)
            if ui.click("Import", **header):
                ui.shot("settings-import")
                close_popover()  # Escape closes the menu before Settings
            if ui.click("Customize", **header) and ui.wait("Revert", **header):
                ui.key(*["Down"] * 57, settle=3)
                ui.shot("settings-theme")
            # Pro's last days, read as its page opens again. The strip over the window,
            # then the page, each with the field for a code and nothing typed in it.
            plan.write_text(json.dumps(dict(plan="pro_trial", state="expiring", expires_at=iso(NOW + 5 * 86400),
                                            days_left=5, limits=limits, billing_open=True)))
            ui.click("Pro", **pages)
            ui.wait("Ends", min_x=PANEL)
            close_popover()
            strip = dict(min_x=W // 2, max_y=110)
            if ui.click("Keep", **strip) and ui.click("Paste", **strip):
                ui.shot("pro-strip-code")
                ui.key("ctrl+comma", settle=3)
                ui.shot("settings-pro-code")
            print("done")
    finally:
        (OUT / "requests.json").write_text(json.dumps(requests, indent=2))
        server.shutdown()
        server.server_close()
        for sock in (profile_sock, shells):
            subprocess.run(["tmux", "-S", sock, "kill-server"], env=env, capture_output=True, check=False)
