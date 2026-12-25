#!/usr/bin/env python3
"""Shoot the orchestrator step of a first run on a computer that can't sandbox an
agent yet: three things missing with one long command for all, before and after it
is copied, one that Core knows no command for, the restart offered once nothing is
missing, and an older Core, which can't say what is missing, only its service's
reason. Then a profile the service doesn't serve, and on a computer that can, a
tool that Core hasn't seen yet, the same once its service is known to miss it, a
start refused for want of an account, a tool that is too old, an earlier start left
open, a name and instructions left empty, a tool to sign in to, and one signed in
to with an address. Then a start refused because a tool is in the sandbox's way, and
for want of a sandbox: with Core's reason, the same with a tool that may be why, and
with a restart as its step. Last the workspace that a skipped first run leaves, once
its tab is closed, and its profile's page in Settings.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 first.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run; Core is a stand-in, and nothing it
names is ever run. In a low window each picture has a second one, NAME-end, of
the same step scrolled to its end, and a refused start a third, NAME-as-it-comes,
where Return left the step.
"""
import http.server, json, sys, tempfile, time
from pathlib import Path
from types import SimpleNamespace

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
if len(sys.argv) < 4 or sys.argv[3] != "-":
    sys.exit(__doc__)
ROOT, OUT = Path(sys.argv[1]), Path(sys.argv[2])
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()
from linux_smoke import DEFAULT_MACHINE, DEFAULT_PROFILE, prepare_profile_env, send_json, start_unix_server
from window import open_window, window_manager

NOTHING = dict(items=[], has_more=False, next_cursor=None, requests=[], runs=[], browsers=[], sign_ins=[], total=0)
TOOLS = [("claude", "Claude Code"), ("codex", "Codex")]
RUNTIMES = dict(schema_version=1, items=[
    dict(id=id, display_name=name, available=True, setup_supported=True, models=[], efforts=[], authentication="unknown") for id, name in TOOLS])


def accounts(signed_in=True, hint=None, **capabilities):
    """Each tool's accounts, one or none, signed in as `hint`, and what Core can do with the tool."""
    capabilities = dict(dict(sign_in=True, managed_modes=["sandboxed", "unsandboxed"]), **capabilities)
    return dict(schema_version=1, machine=DEFAULT_MACHINE, revision=1, config_revision=1, runtimes=[
        dict(runtime=id, default_account_id=id if signed_in else None, capabilities=capabilities,
             items=[dict(id=id, runtime=id, label="Personal", hint=hint, is_default=True, quota=dict(state="healthy"))] if signed_in else [])
        for id, _ in TOOLS])


UNSEEN = accounts(False, sign_in=False, managed_modes=[], reason="not_installed")
TOO_OLD = accounts(sign_in=False, managed_modes=[], reason="unsupported_version", installed_version="0.1.0", minimum_version="0.2.0")
# How the service lists a profile it could not open, and how setup refuses a start.
NOT_SERVED = dict(state="failed", profile_id=DEFAULT_PROFILE, display_name=None, accounts=None, code="settings_unreadable",
                  reason="The profile's settings could not be read: example.toml, line 12, isn't a setting this version knows.")
REFUSED = dict(schema_version=4, request_id="__REQ_ID__", seq=1, type="result", action="first_agent", status="action_required",
               code="account_required", message="Sign in to Claude Code first, then try again", completed_steps=[], retry="new_request",
               data=dict(agent_name="orchestrator", ready="not_started", launch_id=None, greeting_delivery_id=None, evidence=""))
# What Core 0.5.5 found as its service started on Ubuntu 24.04's first kernel.
CANNOT = ("the sandbox probe failed: agent-interface confine: the sandbox could not be applied: cannot create the required "
          "Landlock ruleset (ABI 6 or later, Linux 6.12): partially incompatible access-rights: "
          "BitFlags<AccessFs>(0b1000000000000000, IoctlDev)")

# Example words and commands, as long as real ones.
KERNEL = dict(what="kernel", title="A newer Linux kernel", needs_password=True,
              why="The sandbox needs parts of Linux that this system's kernel doesn't have yet. The command adds a newer one beside it, "
                  "and the computer uses that one from its next start.",
              command="sudo apt install -y example-kernel-24.04")
PERMISSION = dict(what="user_namespaces", title="Permission to make a sandbox", needs_password=True,
                  why="This system lets no program make the sandbox an agent runs in unless it is allowed to. The command allows it "
                      "for Agent Interface Core on this computer, and for no other program.",
                  command="echo 'allow \"/home/me/.local/bin/agent-interface\"' | sudo tee /etc/example.d/agent-interface > /dev/null "
                          "&& sudo example-reload /etc/example.d/agent-interface")
HELPER = dict(what="network_helper", title="A newer network helper", needs_password=True,
              why="An agent in a sandbox reaches the network through this helper. The one this system has is too old for it.",
              command="d=$(mktemp -d) && curl -fsSLo \"$d/helper.deb\" 'https://example.com/pool/main/h/helper/helper_1.0-1_amd64.deb' "
                      f"&& echo \"{'0123456789abcdef' * 4}  $d/helper.deb\" | sha256sum -c && sudo apt install -y \"$d/helper.deb\"")
ALL = [KERNEL, PERMISSION, HELPER]
THREE = dict(ready=False, missing=ALL, command=" && ".join(one["command"] for one in ALL), then="restart_computer")
UNKNOWN = dict(ready=False, command=None, then="nothing", missing=[
    dict(HELPER, command=None, why="An agent in a sandbox reaches the network through this helper, and this system doesn't have it.")])
READY = dict(ready=True, missing=[], command=None, then="nothing")


def step(ui, name, word, *, moving=False, answer=False):
    """Save the step as `name`, and its end apart where the window is too low for all
    of it. `word` is of what the picture is for. A `moving` step is never still. An
    `answer` is drawn there as it came, too, before anything scrolls."""
    if moving:
        time.sleep(5)
    else:
        ui.still()
    if H < 800:
        if answer:
            ui.shot(f"{name}-as-it-comes")
        ui.scroll(W // 2, H // 2, up=True, times=40)
        ui.shot(name)
        ui.scroll(W // 2, H // 2, times=40)
        name += "-end"
    ui.wait(word)
    ui.shot(name)


def newer(ui, core):
    step(ui, "1-three-missing", "Copy")
    # Enter is the main button: it copies the command, then checks again.
    ui.key("Return")
    step(ui, "2-copied", "Copied")
    core.answers(UNKNOWN)
    ui.key("Return")
    step(ui, "3-no-command", "knows")
    core.answers(READY)
    ui.key("Return")
    step(ui, "4-restart", "restarts")


def older(ui, _):
    step(ui, "5-older-core", "Details")
    ui.click("fix")
    step(ui, "6-older-core-help", "doctor")


def not_served(ui, core):
    # Return does nothing while the check that comes first is under way.
    ui.still()
    core.replies["/health"] = None
    core.unserved.write_text(json.dumps(NOT_SERVED))
    ui.key("Return")
    step(ui, "7-not-served", "running")


def unseen(ui, _):
    step(ui, "8-checking-a-tool", "Checking", moving=True)
    # It is asked about for two minutes; the turning arc stops after that.
    time.sleep(120)
    step(ui, "10-missed-tool", "again")


def refused(ui, core):
    # The account is gone by the time the agent starts.
    core.replies["/api/runtime-accounts"] = accounts(False)
    ui.key("Return")
    step(ui, "9-account-required", "first")


def too_old(ui, _):
    # Its button is never pressed: it runs the real installer.
    step(ui, "13-tool-too-old", "later")


def left_open(ui, core):
    # The service doesn't answer the start, which stays open: once Earlier setups was
    # looked at, it is one of those. A low window is made larger to click there.
    core.refusal.write_text(json.dumps(dict(REFUSED, code="service_unavailable", message="The service did not answer",
                                            retry="same_request")) + "\n")
    if H < 800:
        ui.resize(1000, 900)
    ui.key("Return")
    ui.still()
    ui.click("setups")
    ui.still()
    ui.key("Escape")
    if H < 800:
        ui.resize(W, H)
    step(ui, "14-earlier-start-open", "forget")


def left_empty(ui, _):
    if H < 800:
        ui.resize(1000, 900)
    # The name has the keys as the step arrives.
    ui.key("ctrl+a")
    ui.key("BackSpace")
    # Own instructions are chosen, and More options closed over them.
    ui.click("options")
    ui.click("own")
    ui.scroll(W // 2, H // 2, up=True, times=40)
    ui.click("options")
    if H < 800:
        ui.resize(W, H)
    step(ui, "15-nothing-written", "Write")


def not_signed_in(ui, _):
    step(ui, "16-not-signed-in", "terminal")


def signed_in_as(ui, _):
    step(ui, "17-signed-in-as", "Start")


def why_refused(ui, core):
    health = core.replies["/health"]
    git = dict(name="git", needed="2.0", found=None)
    install = dict(git, restart=False, message="Install Git on this computer. Then run `agent-interface service install` in a "
                                               "new terminal, so that the service finds it.")
    # Core says that a tool is in the way, and which needs more than a restart.
    core.refusal.write_text(json.dumps(dict(REFUSED, code="sandbox_unavailable", reason="tool_unusable", message=(
        "a sandboxed launch is refused: the service found no git when it started: install it on the service's PATH and "
        "restart the service"))) + "\n")
    health["tools_missing"] = [install]
    ui.key("Return")
    step(ui, "21-refused-tool-in-the-way", "Install", answer=True)
    # Check again finds none, so the next press starts anew, now refused without that word.
    del health["tools_missing"]
    ui.key("Return")
    ui.still()
    # Example words, as long as real ones, with a path that no line holds in a low window.
    core.refusal.write_text(json.dumps(dict(REFUSED, code="sandbox_unavailable", message=(
        "the sandbox can't use the git at /opt/example/version-manager/installed-programs/versions-kept-side-by-side/current/"
        "shims/bin/git, as it starts another program: put that program itself on the service's PATH"))) + "\n")
    ui.key("Return")
    step(ui, "18-refused-why", "another")
    # Refused again, now with a tool that needs more than a restart.
    health["tools_missing"] = [install]
    ui.key("Return")
    step(ui, "19-refused-tool", "Install")
    health["tools_missing"] = [dict(git, restart=True, message="Git came after the service had started. The service finds it once it "
                                    "restarts.")]
    ui.key("Return")
    step(ui, "20-refused-tool-restart", "came")


def without_tabs(ui, _):
    # A first run that is skipped leaves one tab. Without it, and with no agent in
    # the profile, its workspace offers the orchestrator.
    ui.scroll(W // 2, H // 2, times=40)
    ui.click("Skip")
    ui.still()
    ui.key("ctrl+shift+w")
    step(ui, "11-workspace-without-tabs", "orchestrator")
    # So does the profile's page in Settings, near its end. A low window is also a
    # narrow one, where the pages of Settings are icons without a name to click.
    low = H < 800
    if low:
        ui.resize(1000, 900)
    ui.key("ctrl+comma")
    ui.click("Profiles")
    ui.click("Work", min_y=150)
    if low:
        ui.resize(W, H)
    ui.scroll(W // 2, H // 2, times=60)
    ui.still()
    ui.wait("orchestrator", min_y=H // 4)
    ui.shot("12-profile-in-settings")


def first_run(draw, check, capabilities, *, cannot=CANNOT, held=accounts()):
    """`draw` over a first run that made its profile and carries on at the orchestrator,
    with a Core that answers `check`, or doesn't know the question, whose service says it
    `cannot` make a sandbox and has the accounts `held`."""
    with tempfile.TemporaryDirectory(prefix="ai-first-") as d:
        root = Path(d)
        env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
        settings = root / "config/agent-interface/settings.toml"
        settings.write_text(settings.read_text().replace("\ndone = true\n", f'\ndone = false\nprofile = "{DEFAULT_PROFILE}"\n'))
        answer = root / "sandbox.json"
        answers = lambda check: answer.write_text(json.dumps(check))
        if check:
            answers(check)
        (root / "runtimes.json").write_text(json.dumps(RUNTIMES))
        unserved, refusal = root / "unserved.json", root / "refusal.json"
        refusal.write_text(json.dumps(REFUSED) + "\n")
        core = root / ".local/bin/agent-interface"
        core.write_text(f"""#!/bin/sh
[ "$1 $2" = "profiles show" ] && [ -f '{unserved}' ] && cat '{unserved}' && exit 0
""" + core.read_text().removesuffix("exit 2\n") + f"""case "$*" in
"sandbox check --json") [ -f '{answer}' ] && cat '{answer}' && exit 0;;
"runtimes --json") cat '{root}/runtimes.json'; exit 0;;
"setup --file "*) id=$(sed -n 's/.*"request_id": *"\\([^"]*\\)".*/\\1/p' "$3"); sed "s/__REQ_ID__/$id/" '{refusal}'; exit 3;;
esac
exit 2
""")
        replies = {
            "/health": dict(healthy=True, version="0.5.6", **(dict(cannot_confine=cannot) if cannot else {})),
            "/api/profile": dict(served, capabilities=capabilities),
            "/api/status/services": dict(machines=[dict(served["machine"], name="laptop", home=True, state="online")]),
            "/api/runtime-accounts": held,
        }

        class Provider(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                path = self.path.partition("?")[0]
                if path.startswith("/api/conversations") or path == "/api/stream":
                    return send_json(self, 404, {})
                reply = replies.get(path, NOTHING)
                send_json(self, 503 if reply is None else 200, reply or {})

            def do_POST(self):
                self.rfile.read(int(self.headers.get("Content-Length") or 0))
                send_json(self, 404, {})

            do_PUT = do_DELETE = do_PATCH = do_POST

            def log_message(self, *_):
                pass

        server = start_unix_server(socket_path, Provider)
        try:
            # First run opens over the person's own library only, here this run's.
            with open_window(ROOT, env, None, OUT, (W, H), log=f"app-{draw.__name__}.txt") as ui:
                # The step's title: in sight in a window of any height, and read in every theme.
                ui.wait("Start", tries=90)
                draw(ui, SimpleNamespace(answers=answers, replies=replies, unserved=unserved, refusal=refusal))
        finally:
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="ai-first-wm-") as d:
        env, *_ = prepare_profile_env(Path(d))
        with window_manager(env, OUT):
            first_run(newer, THREE, ["setup_agent_mode_v1"])
            first_run(older, None, [])
            first_run(not_served, UNKNOWN, ["setup_agent_mode_v1"])
            first_run(unseen, READY, [], cannot=None, held=UNSEEN)
            first_run(refused, READY, [], cannot=None)
            first_run(too_old, READY, [], cannot=None, held=TOO_OLD)
            first_run(left_open, READY, [], cannot=None)
            first_run(left_empty, READY, [], cannot=None)
            first_run(not_signed_in, READY, [], cannot=None, held=accounts(False))
            first_run(signed_in_as, READY, [], cannot=None, held=accounts(hint="name@example.com"))
            first_run(why_refused, READY, ["setup_agent_mode_v1"], cannot=None)
            first_run(without_tabs, READY, [])
            print("done")
