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


def prepare_output(output, *, clear_pngs=True):
    """Create `output` and optionally remove PNG captures from earlier runs."""
    output.mkdir(parents=True, exist_ok=True)
    if clear_pngs:
        for earlier in output.glob("*.png"):
            earlier.unlink()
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


def prepare_profile_env(
    root,
    *,
    profile_id=DEFAULT_PROFILE,
    machine_id=DEFAULT_MACHINE,
    extra_strip_prefixes=(),
    extra_pop_keys=(),
    settings_prefix="",
    include_xdg_cache=True,
):
    """Create an isolated HOME, XDG, tmux, settings and fake `backbone` CLI.

    Returns `(env, served_identity, api_socket_path)`.
    """
    strip_prefixes = ("BACKBONE_", "AGENT_INTERFACE_", "AGENT_BROWSER_", *extra_strip_prefixes)
    env = {
        k: v
        for k, v in os.environ.items()
        if k != "TMUX" and not k.startswith(strip_prefixes)
    }
    # The app's interactive login shell reads a file ENV or BASH_ENV names
    # after .profile, which could put another `backbone` first again.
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
    if include_xdg_cache:
        env["XDG_CACHE_HOME"] = str(root / "cache")
    (root / "tmux").mkdir(mode=0o700)
    settings = root / "config/agent-interface"
    settings.mkdir(parents=True)
    (settings / "settings.toml").write_text(
        f"{settings_prefix}[setup]\nintro_seen = true\ndone = true\n"
        + accepted_terms()
    )
    # A stand-in for the service: a `backbone` command that lists one served
    # profile, whose private socket below answers the reads.
    profile = root / "backbone/profiles" / profile_id
    profile.mkdir(mode=0o700, parents=True)
    served = dict(
        protocol_version=2,
        profile_id=profile_id,
        instance_id=DEFAULT_INSTANCE,
        machine=dict(id=machine_id),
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
    (commands / "backbone").write_text(
        '#!/bin/sh\n'
        'if [ "$#" -eq 3 ] && [ "$1" = profiles ] && [ "$2" = list ] && [ "$3" = --json ]; then\n'
        f"    printf '%s' {listed}; exit 0\n"
        'fi\n'
        'if [ "$#" -eq 5 ] && [ "$1" = profiles ] && [ "$2" = show ] && [ "$3" = --json ] '
        f'&& [ "$4" = -- ] && [ "$5" = {profile_id} ]; then\n'
        f"    printf '%s' {shown}; exit 0\n"
        'fi\n'
        'exit 2\n'
    )
    (commands / "backbone").chmod(0o755)
    # The app asks a login shell, then PATH, for `backbone`: this fixture must
    # come first in both, whatever the runner has installed.
    env.update(SHELL="/bin/sh", PATH=f"{commands}:{env.get('PATH', '')}")
    (root / ".profile").write_text(
        f'PATH={shlex.quote(str(commands))}:"$PATH"\nexport PATH\n'
    )
    return env, served, socket_path


def send_json(handler, status, body=None):
    """Write a JSON (or empty 204) HTTP response on a BaseHTTPRequestHandler."""
    if status == 204:
        handler.send_response(status)
        handler.end_headers()
        return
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


# Wider than a workspace view's column and the panel beside it, so the column
# is centred in its pane. The screen has to be wider still.
WIDE = 2100


def _edges(words, starts, ends):
    """Where each of `starts` begins and each of `ends` stops, each word the
    first of its spelling from the top of what `words()` reads."""
    def read():
        found = {}
        for row in sorted(words(), key=lambda w: (int(w["top"]), int(w["left"]))):
            found.setdefault((row.get("text") or "").strip().strip(".,:;?‘'\"“"), row)
        return found if all(word in found for word in (*starts, *ends)) else None

    found = wait_for(read, f"the words {(*starts, *ends)}", seconds=40)
    return (
        [int(found[word]["left"]) for word in starts],
        [int(found[word]["left"]) + int(found[word]["width"]) for word in ends],
    )


def one_column(words, widen, starts, ends, slack=3):
    """Check that a view's bar, content and footer share one column.

    `words()` reads the window as OCR rows and `widen()` makes it `WIDE`.
    `starts` names a word from each row that keeps its distance to the
    column's left edge, `ends` a word from each that keeps its distance to
    the right edge, each the first of its spelling from the top. Widened,
    the column is centred, so every start moves right by one distance and
    every end by another; a row on a column of its own moves differently.
    """
    before = _edges(words, starts, ends)
    widen()
    after = _edges(words, starts, ends)
    for names, was, now in zip((starts, ends), before, after):
        moved = [n - w for n, w in zip(now, was)]
        # Unmoved, the pane is no wider than the column and nothing is shown.
        assert not moved or min(moved) > 10 * slack, f"the column is not centred: {dict(zip(names, moved))}"
        assert not moved or max(moved) - min(moved) <= slack, (
            f"rows on different columns: {dict(zip(names, moved))} moved")


def pane_wide(words, widen, starts, ends, slack=3):
    """Check that the rows over something opened run from edge to edge.

    As `one_column`, for a document or a workbook, which fills its pane: the
    bar and the toolbar under it start at the pane's left edge and end at
    its right one. Widened, every start stays where it was and every end
    moves right with the pane; a row left in the centred column moves its
    start.
    """
    before = _edges(words, starts, ends)
    widen()
    after = _edges(words, starts, ends)
    (began, ended) = ([n - w for n, w in zip(now, was)] for was, now in zip(before, after))
    assert ended and min(ended) > 10 * slack, f"the pane is no wider: {dict(zip(ends, ended))}"
    assert max(ended) - min(ended) <= slack, f"rows end apart: {dict(zip(ends, ended))} moved"
    assert all(abs(moved) <= slack for moved in began), (
        f"rows left the pane's edge: {dict(zip(starts, began))} moved")


def run_command(env, *args, check=True, ocr_timeout=60):
    """Run an X11 or OCR helper command with bounded tesseract concurrency."""
    reading = args[0] == "tesseract"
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


def kill_profile_tmux(root, env):
    """Stop the private fixture tmux server if one was started."""
    subprocess.run(
        ["tmux", "-S", str(root / "tmux/profile.sock"), "kill-server"],
        env=env,
        capture_output=True,
        check=False,
    )
