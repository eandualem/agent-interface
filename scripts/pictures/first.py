#!/usr/bin/env python3
"""Shoot the orchestrator step of a first run on a computer that can't sandbox an
agent yet: three things missing with one long command for all, one that Core knows
no command for, the restart offered once nothing is missing, and an older Core,
which can't say what is missing, only its service's reason.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 first.py ROOT OUT - [THEME] [WIDTH HEIGHT]
HOME, XDG and tmux are private to this run; Core is a stand-in, and nothing it
names is ever run. In a low window each picture has a second one, NAME-end, of
the same step scrolled to its end.
"""
import http.server, json, sys, tempfile
from pathlib import Path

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
ACCOUNTS = dict(schema_version=1, machine=DEFAULT_MACHINE, revision=1, config_revision=1, runtimes=[
    dict(runtime=id, default_account_id=id, capabilities=dict(sign_in=True, managed_modes=["sandboxed", "unsandboxed"]),
         items=[dict(id=id, runtime=id, label="Personal", is_default=True, quota=dict(state="healthy"))]) for id, _ in TOOLS])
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
                  command="echo 'allow \"/home/example/.local/bin/agent-interface\"' | sudo tee /etc/example.d/agent-interface > /dev/null "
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


def step(ui, name, word):
    """Save the step as `name`, and its end apart where the window is too low for all
    of it. `word` is of what the picture is for."""
    ui.still()
    if H < 800:
        ui.scroll(W // 2, H // 2, up=True, times=40)
        ui.shot(name)
        ui.scroll(W // 2, H // 2, times=40)
        name += "-end"
    ui.wait(word)
    ui.shot(name)


def newer(ui, answers):
    step(ui, "1-three-missing", "Copy")
    # Enter is the main button: Check again.
    answers(UNKNOWN)
    ui.key("Return")
    step(ui, "2-no-command", "knows")
    answers(READY)
    ui.key("Return")
    step(ui, "3-restart", "restarts")


def older(ui, _):
    step(ui, "4-older-core", "Details")
    ui.click("fix")
    step(ui, "5-older-core-help", "doctor")


def first_run(draw, check, capabilities):
    """`draw` over a first run that made its profile and carries on at the orchestrator,
    with a Core that answers `check`, or doesn't know the question."""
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
        core = root / ".local/bin/agent-interface"
        core.write_text(core.read_text().removesuffix("exit 2\n") + f"""case "$*" in
"sandbox check --json") [ -f '{answer}' ] && cat '{answer}' && exit 0;;
"runtimes --json") cat '{root}/runtimes.json'; exit 0;;
esac
exit 2
""")
        replies = {
            "/health": dict(healthy=True, version="0.5.5", cannot_confine=CANNOT),
            "/api/profile": dict(served, capabilities=capabilities),
            "/api/runtime-accounts": ACCOUNTS,
        }

        class Provider(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                path = self.path.partition("?")[0]
                if path.startswith("/api/conversations") or path == "/api/stream":
                    return send_json(self, 404, {})
                send_json(self, 200, replies.get(path, NOTHING))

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
                ui.wait("sandbox", tries=90)
                draw(ui, answers)
        finally:
            server.shutdown()
            server.server_close()


with tempfile.TemporaryDirectory(prefix="ai-first-wm-") as d:
    env, *_ = prepare_profile_env(Path(d))
    with window_manager(env, OUT):
        first_run(newer, THREE, ["setup_agent_mode_v1"])
        first_run(older, None, [])
        print("done")
