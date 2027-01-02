#!/usr/bin/env python3
"""Prepare the pinned, patched terminal source without editing a caller's checkout."""

import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]
MANIFEST = json.loads((ROOT / "native/ghostty.json").read_text())
PATCH = ROOT / "native/ghostty.patch"
SOURCE_URL = "https://github.com/ghostty-org/ghostty.git"
# Seconds for each try. Git waits without end on a connection that hangs, while
# a new one takes seconds. The last try has no limit, for a slow line.
FETCH_LIMITS = (30, 60, None)


def verify(source):
    try:
        str(source).encode("utf-8")
    except UnicodeEncodeError:
        raise SystemExit("The native binding requires a UTF-8 source path") from None
    for name, expected in MANIFEST["files"].items():
        path = source / name
        if (
            not path.is_file()
            or hashlib.sha256(path.read_bytes()).hexdigest() != expected
        ):
            raise SystemExit(f"Native source does not match the required patch: {path}")


def fetch(folder, env, url, commit):
    """Fetch `commit` into a new repository under `folder` and return its path."""
    for number, limit in enumerate(FETCH_LIMITS, 1):
        # A stopped try leaves its locks behind, so each one gets its own folder.
        source = folder / f"source-{number}"
        source.mkdir()
        subprocess.run(["git", "init", "--quiet"], cwd=source, env=env, check=True)
        command = ["git", "fetch", "--quiet", "--depth=1", url, commit]
        # A group of its own: Git's helper holds the connection and outlives Git.
        child = subprocess.Popen(command, cwd=source, env=env, start_new_session=True)
        try:
            status = child.wait(limit)
        except BaseException as error:
            os.killpg(child.pid, signal.SIGKILL)
            child.wait()
            if not isinstance(error, subprocess.TimeoutExpired):
                raise
            print(f"No source after {limit} s, fetching again", file=sys.stderr)
            continue
        if status:
            raise subprocess.CalledProcessError(status, command)
        return source


def main():
    digest = hashlib.sha256(PATCH.read_bytes()).hexdigest()
    if digest != MANIFEST["patch_sha256"]:
        raise SystemExit("native/ghostty.patch does not match native/ghostty.json")
    override = os.environ.get("GHOSTTY_SOURCE_DIR")
    if override is not None:
        source = Path(override)
        verify(source)
        expected = f"ghostty-{MANIFEST['commit']}-{digest}"
        if not source.is_absolute() or source.name != expected:
            raise SystemExit(
                f"GHOSTTY_SOURCE_DIR must be an absolute, immutable path ending in {expected}; "
                "prepare a new directory instead of patching an existing override"
            )
        print(source)
        return

    cache = ROOT / ".native"
    destination = cache / f"ghostty-{MANIFEST['commit']}-{digest}"
    if destination.exists():
        verify(destination)
        print(destination)
        return
    cache.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="prepare-", dir=cache) as temporary:
        env = dict(os.environ, GIT_TERMINAL_PROMPT="0")
        source = fetch(Path(temporary), env, SOURCE_URL, MANIFEST["commit"])

        def git(*args):
            subprocess.run(["git", *args], cwd=source, env=env, check=True)

        git("checkout", "--quiet", "--detach", "FETCH_HEAD")
        git("apply", "--check", str(PATCH))
        git("apply", str(PATCH))
        verify(source)
        try:
            source.rename(destination)
        except OSError:
            # Another preparation may have finished first. Never replace it.
            if not destination.is_dir():
                raise
            verify(destination)
    print(destination)


if __name__ == "__main__":
    main()
