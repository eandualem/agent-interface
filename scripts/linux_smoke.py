"""Shared setup helpers for the Linux Xvfb desktop smoke checks."""
import json
import os
from pathlib import Path
import shlex
import socketserver
import sqlite3
import subprocess
import threading
import time

from accepted_terms import accepted_terms

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_PROFILE = "0a1b2c3d4e5f"
DEFAULT_INSTANCE = "0190c3a2c1107a3b8c9d0e1f2a3b4c5d"
DEFAULT_MACHINE = "5f2c9e0d1b7a4e38"


def prepare_output(output):
    """Create `output`, keeping captures from earlier runs."""
    output.mkdir(parents=True, exist_ok=True)
    return output


def wait_for(check, label, seconds=120):
    """Poll `check` until it returns a truthy value or `seconds` elapses."""
    # One reading may take most of a minute on a constrained runner.
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(0.3)
    raise AssertionError(f"Timed out: {label}")


def prepare_profile_env(root, *, extra_pop_keys=(), settings_prefix=""):
    """Create an isolated HOME, XDG, tmux, settings and fake `agent-interface` CLI.

    Returns `(env, served_identity, api_socket_path)`.
    """
    strip_prefixes = ("AGENT_INTERFACE_", "AGENT_BROWSER_")
    env = {
        k: v
        for k, v in os.environ.items()
        if k != "TMUX" and not k.startswith(strip_prefixes)
    }
    # The app's interactive login shell reads a file ENV or BASH_ENV names
    # after .profile, which could put another `agent-interface` first again.
    for key in ("ENV", "BASH_ENV", *extra_pop_keys):
        env.pop(key, None)
    env.update(
        HOME=str(root),
        XDG_CONFIG_HOME=str(root / "config"),
        XDG_DATA_HOME=str(root / "data"),
        XDG_STATE_HOME=str(root / "state"),
        TMUX_TMPDIR=str(root / "tmux"),
        LIBGL_ALWAYS_SOFTWARE="1",
        # Browser discovery reads this folder before XDG_RUNTIME_DIR, so the
        # app never finds the operator's own agent-browser sessions. A check
        # that wants sessions puts them here.
        AGENT_BROWSER_SOCKET_DIR=str(root / "agent-browser"),
    )
    (root / "tmux").mkdir(mode=0o700)
    settings = root / "config/agent-interface"
    settings.mkdir(parents=True)
    (settings / "settings.toml").write_text(
        f"{settings_prefix}[setup]\nintro_seen = true\ndone = true\n"
        + accepted_terms()
    )
    # A stand-in for the service: an `agent-interface` command that lists one served
    # profile, whose private socket below answers the reads.
    profile = root / "core/profiles" / DEFAULT_PROFILE
    profile.mkdir(mode=0o700, parents=True)
    served = dict(
        protocol_version=2,
        profile_id=DEFAULT_PROFILE,
        instance_id=DEFAULT_INSTANCE,
        machine=dict(id=DEFAULT_MACHINE),
    )
    socket_path = profile / "api.sock"
    entry = dict(
        served,
        state="serving",
        display_name="Work",
        home=True,
        socket=str(socket_path),
        tmux_socket=str(root / "tmux/profile.sock"),
        credential_reference=dict(type="socket"),
    )
    commands = root / ".local/bin"
    commands.mkdir(parents=True)
    listed = shlex.quote(json.dumps(dict(profiles=[entry])))
    shown = shlex.quote(json.dumps(entry))
    # Each argument is checked on its own, so one argument holding spaces
    # does not pass for several.
    (commands / "agent-interface").write_text(
        '#!/bin/sh\n'
        'if [ "$#" -eq 3 ] && [ "$1" = profiles ] && [ "$2" = list ] && [ "$3" = --json ]; then\n'
        f"    printf '%s' {listed}; exit 0\n"
        'fi\n'
        'if [ "$#" -eq 5 ] && [ "$1" = profiles ] && [ "$2" = show ] && [ "$3" = --json ] '
        f'&& [ "$4" = -- ] && [ "$5" = {DEFAULT_PROFILE} ]; then\n'
        f"    printf '%s' {shown}; exit 0\n"
        'fi\n'
        'exit 2\n'
    )
    (commands / "agent-interface").chmod(0o755)
    # The app asks a login shell, then PATH, for `agent-interface`: this fixture must
    # come first in both, whatever the runner has installed.
    env.update(SHELL="/bin/sh", PATH=f"{commands}:{env.get('PATH', '')}")
    (root / ".profile").write_text(
        f'PATH={shlex.quote(str(commands))}:"$PATH"\nexport PATH\n'
    )
    return env, served, socket_path


def send_json(handler, status, body):
    """Write a JSON HTTP response on a BaseHTTPRequestHandler."""
    encoded = json.dumps(body).encode()
    handler.send_response(status)
    handler.send_header("Content-Type", "application/json")
    handler.send_header("Content-Length", str(len(encoded)))
    handler.end_headers()
    handler.wfile.write(encoded)


def start_unix_server(socket_path, handler_cls):
    """Bind a `0o600` threaded Unix HTTP server and serve it in a daemon thread."""
    class Server(socketserver.ThreadingUnixStreamServer):
        daemon_threads = True
        # The app opens about 15 connections at once at its start; the 5 that wait by
        # default make the others fail.
        request_queue_size = 128

    server = Server(str(socket_path), handler_cls)
    os.chmod(socket_path, 0o600)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def write_library(root, model):
    """Create `<root>/library/layouts.db` populated with `model`."""
    library = root / "library"
    library.mkdir()
    with sqlite3.connect(library / "layouts.db") as db:
        db.execute("CREATE TABLE terminal_layout (id INTEGER PRIMARY KEY, value TEXT)")
        db.execute("INSERT INTO terminal_layout VALUES (1, ?)", (json.dumps(model),))
    return library


def run_command(env, *args, check=True, ocr_timeout=60):
    """Run an X11 or picture helper command.

    The ones that work on a picture get one thread, since many are far slower
    on a busy machine, and `ocr_timeout`.
    """
    reading = args[0] in ("convert", "tesseract")
    command_env = {**env, "OMP_THREAD_LIMIT": "1"} if reading else env
    return subprocess.run(
        args,
        env=command_env,
        text=True,
        capture_output=True,
        timeout=ocr_timeout if reading else 15,
        check=check,
    ).stdout.strip()


def terminate_processes(*processes, timeout=10):
    """Terminate still-running subprocesses, killing any that outlast `timeout`."""
    for process in processes:
        if process and process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
