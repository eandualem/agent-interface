#!/usr/bin/env python3
"""Shoot the Code repositories list under Xvfb.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 code.py ROOT OUT - [THEME] [WIDTH HEIGHT]
Everything (HOME, XDG, repositories, fake Core) is private to this run; every
agent, repository, branch and commit below is invented sample data.
"""
import http.server
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
ROOT, OUT = Path(sys.argv[1]), Path(sys.argv[2])
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()

from linux_smoke import (
    prepare_profile_env,
    send_json,
    start_unix_server,
    wait_for,
    write_library,
)
from window import open_window, window_manager

NOW = int(time.time())


def git(cwd, *args, stamp=None):
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(cwd),
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_AUTHOR_NAME": "Sample Developer",
        "GIT_AUTHOR_EMAIL": "sample@example.invalid",
        "GIT_COMMITTER_NAME": "Sample Developer",
        "GIT_COMMITTER_EMAIL": "sample@example.invalid",
    }
    if stamp is not None:
        date = f"{int(stamp)} +0000"
        env["GIT_AUTHOR_DATE"] = date
        env["GIT_COMMITTER_DATE"] = date
    subprocess.run(
        ["git", *args],
        cwd=str(cwd),
        env=env,
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )


def write_lines(path, count, prefix, stamp):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(f"{prefix} {i:05d}\n" for i in range(1, count + 1)))
    os.utime(path, (stamp, stamp))


def init_repo(repo_dir, subject, stamp, files=None):
    repo_dir.mkdir(parents=True, exist_ok=True)
    git(repo_dir, "init", "-q", "-b", "main", stamp=stamp)
    readme = repo_dir / "README.md"
    readme.write_text(f"# {repo_dir.name}\n")
    os.utime(readme, (stamp, stamp))
    for rel, count, prefix in files or []:
        write_lines(repo_dir / rel, count, prefix, stamp)
    git(repo_dir, "add", "-A", stamp=stamp)
    git(repo_dir, "commit", "-qm", subject, stamp=stamp)


def build_fixtures(repos_root):
    """Create invented private Git repositories spanning several days."""
    # 1. Two long changed worktrees with large counts, two agents (one working).
    harbor = repos_root / "harbor-router"
    base_ts = NOW - 6 * 3600
    init_repo(
        harbor,
        "Initialize packet router skeleton",
        base_ts,
        files=[
            ("src/router.rs", 3210, "// router line"),
            ("src/handshake.rs", 1140, "// handshake line"),
        ],
    )
    wt_stream = repos_root / "harbor-router-stream"
    ts_stream = NOW - 3600
    git(
        harbor,
        "worktree",
        "add",
        "-q",
        "-b",
        "feature/streaming-backpressure-queue-window",
        str(wt_stream),
        "main",
        stamp=ts_stream,
    )
    write_lines(wt_stream / "src/router.rs", 0, "", ts_stream)
    write_lines(wt_stream / "src/backpressure.rs", 19420, "// frame", ts_stream)
    git(wt_stream, "add", "-A", stamp=ts_stream)
    git(
        wt_stream,
        "commit",
        "-qm",
        "Route backpressure frames across paired workers",
        stamp=ts_stream,
    )
    os.utime(wt_stream / "src/backpressure.rs", (ts_stream, ts_stream))

    wt_handshake = repos_root / "harbor-router-handshake"
    ts_handshake = NOW - 2 * 3600
    git(
        harbor,
        "worktree",
        "add",
        "-q",
        "-b",
        "fix/reconnect-handshake-timeout-budget",
        str(wt_handshake),
        "main",
        stamp=ts_handshake,
    )
    write_lines(wt_handshake / "src/handshake.rs", 0, "", ts_handshake)
    write_lines(wt_handshake / "src/timeout_budget.rs", 12180, "// budget", ts_handshake)
    git(wt_handshake, "add", "-A", stamp=ts_handshake)
    git(
        wt_handshake,
        "commit",
        "-qm",
        "Budget reconnect handshakes per peer",
        stamp=ts_handshake,
    )
    os.utime(wt_handshake / "src/timeout_budget.rs", (ts_handshake, ts_handshake))

    # 2. Today: one changed worktree tag.
    lantern = repos_root / "lantern-index"
    init_repo(
        lantern,
        "Prepare shard reader",
        NOW - 7 * 3600,
        files=[("src/ranker.rs", 65, "// old ranker")],
    )
    wt_ranker = repos_root / "lantern-index-ranker"
    ts_ranker = NOW - 3 * 3600
    git(
        lantern,
        "worktree",
        "add",
        "-q",
        "-b",
        "topic/incremental-ranker",
        str(wt_ranker),
        "main",
        stamp=ts_ranker,
    )
    write_lines(wt_ranker / "src/ranker.rs", 0, "", ts_ranker)
    write_lines(wt_ranker / "src/incremental.rs", 340, "// token offset", ts_ranker)
    git(wt_ranker, "add", "-A", stamp=ts_ranker)
    git(
        wt_ranker,
        "commit",
        "-qm",
        "Index incremental token offsets for fast lookup",
        stamp=ts_ranker,
    )
    os.utime(wt_ranker / "src/incremental.rs", (ts_ranker, ts_ranker))

    # 3. Yesterday: clean repository.
    cobalt = repos_root / "cobalt-ledger"
    init_repo(
        cobalt,
        "Verify balanced journal entries before snapshot",
        NOW - 26 * 3600,
    )

    # 4. Last week: clean repository.
    quartz = repos_root / "quartz-parser"
    init_repo(
        quartz,
        "Stream nested grammar tokens without copying",
        NOW - 4 * 86400,
    )

    # 5. Earlier month: clean repository.
    terracotta = repos_root / "terracotta-cli"
    init_repo(
        terracotta,
        "Format table output with fixed column widths",
        NOW - 35 * 86400,
    )

    # 6. Unreadable repository (discovered by place::find, fails git read).
    meadow = repos_root / "meadow-bridge"
    init_repo(meadow, "Draft bridge transport", NOW - 12 * 86400)
    (meadow / ".git/config").write_text("[broken\n")

    return {
        "sparrow": ("codex", "busy", 180, wt_stream),
        "kestrel": ("claude", "idle", 900, wt_handshake),
        "marlin": ("antigravity", "idle", 1400, wt_ranker),
        "osprey": ("codex", "idle", 3600, cobalt),
        "finch": ("claude", "idle", 7200, quartz),
        "wren": ("antigravity", "idle", 9000, terracotta),
        "plover": ("codex", "idle", 5400, meadow),
    }


with tempfile.TemporaryDirectory(prefix="ai-code-") as d:
    root = Path(d)
    env, served, socket_path = prepare_profile_env(
        root, settings_prefix=f'theme = "{THEME}"\n'
    )
    agents_by_name = build_fixtures(root / "repos")
    mode = {"agents": "full"}
    polls = {"n": 0}
    requests = []

    def agent_item(name, runtime, state, since, folder):
        return dict(
            name=name,
            registration_id="r-" + name,
            runtime=runtime,
            model=None,
            role="main",
            state=state,
            online=True,
            state_since=NOW - since,
            dir=str(folder),
            machine=dict(id=served["machine"]["id"], name="linux-build-1"),
        )

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            path = self.path.split("?", 1)[0]
            status = 200
            body = dict(items=[], has_more=False, next_cursor=None, next_before_id=None)
            if path == "/health":
                body = dict(status="ok", version="0.5.5")
            elif path == "/api/profile":
                body = served
            elif path == "/api/agents":
                polls["n"] += 1
                which = mode["agents"]
                if which == "full":
                    names = list(agents_by_name.keys())
                elif which == "clean":
                    names = ["osprey", "finch"]
                else:
                    names = []
                body = dict(
                    items=[
                        agent_item(name, *agents_by_name[name]) for name in names
                    ]
                )
            elif path.startswith("/api/conversations") or path == "/api/stream":
                status, body = 404, {}
            send_json(self, status, body)

        def do_POST(self):
            requests.append("POST " + self.path)
            send_json(self, 404, {})

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)

    code_tab = dict(
        id="000000000002",
        name="Code",
        focus="000000000003",
        tree=dict(id="000000000003", agent=None, view="reports", view_feed="code"),
    )
    model = dict(
        version=2,
        focus=False,
        selected="000000000001",
        workspaces=[
            dict(
                id="000000000001",
                name="Sample space",
                profile_id=served["profile_id"],
                selected="000000000002",
                tabs=[code_tab],
            )
        ],
    )
    library = write_library(root, model)

    try:
        with window_manager(env, OUT), open_window(
            ROOT, env, library, OUT, (W, H)
        ) as ui:
            PANEL = 260

            # 01: Full list at wide size (several days, two long tags with large
            # counts, one tag, clean repos, unreadable repo, two agents, one working).
            wait_for(lambda: polls["n"] >= 1, "initial agents poll", 60)
            time.sleep(5)
            ui.still()
            ui.shot("01-code-list")

            # 02: One agent chosen from the Agents column.
            if ui.click("sparrow", tries=8, min_x=PANEL, max_x=PANEL + 260, min_y=160):
                time.sleep(2)
                ui.shot("02-code-agent-chosen")
                ui.click(
                    "repositories",
                    tries=6,
                    min_x=PANEL,
                    max_x=PANEL + 260,
                    min_y=60,
                    max_y=260,
                )

            # 03: Nothing found via search.
            if not ui.click(
                "repository",
                tries=6,
                min_x=PANEL,
                max_x=PANEL + 260,
                min_y=40,
                max_y=180,
            ):
                ui.key("slash")
            ui.command(
                "xdotool", "type", "--clearmodifiers", "--delay", "40", "zzznomatch"
            )
            time.sleep(2)
            ui.shot("03-code-nothing-found")
            ui.key("ctrl+a")
            ui.key("BackSpace")
            ui.key("Escape")
            time.sleep(1.5)

            # 04: Code in a pane ~1100 px wide (two tags, shrinking names).
            ui.resize(1396, 900)
            ui.still()
            ui.shot("04-code-1100")

            # 05: Code in a pane ~900 px wide (left column + one tag, cut name).
            ui.resize(1196, 900)
            ui.still()
            ui.shot("05-code-900")

            # 06: Slim pane (< 900 px) with choices menu open.
            ui.resize(980, 820)
            ui.still()
            if ui.click("repositories", tries=8, min_x=PANEL, max_y=140):
                time.sleep(1.5)
                ui.shot("06-code-slim-choices")
                ui.key("Escape")
            else:
                ui.shot("06-code-slim-choices")

            # Back to wide for empty states.
            ui.resize(W, H)
            ui.still()

            # 07: Being changed with nothing (only clean repositories active).
            before = polls["n"]
            mode["agents"] = "clean"
            wait_for(lambda: polls["n"] > before, "clean agents poll", 30)
            time.sleep(3)
            if ui.click(
                "changed",
                tries=8,
                min_x=PANEL,
                max_x=PANEL + 260,
                min_y=80,
                max_y=280,
            ):
                time.sleep(2)
                ui.shot("07-code-being-changed-empty")
                ui.click(
                    "repositories",
                    tries=6,
                    min_x=PANEL,
                    max_x=PANEL + 260,
                    min_y=60,
                    max_y=260,
                )

            # 08: No repositories yet.
            before = polls["n"]
            mode["agents"] = "empty"
            wait_for(lambda: polls["n"] > before, "empty agents poll", 30)
            time.sleep(3)
            ui.still()
            ui.shot("08-code-no-repositories")
            print("done")
    finally:
        (OUT / "requests.json").write_text(json.dumps(requests, indent=2))
        server.shutdown()
        server.server_close()
