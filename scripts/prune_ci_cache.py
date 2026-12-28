#!/usr/bin/env python3
"""Leave out of CI's Cargo cache what the next run would not use.

A fresh checkout gives every workspace source a new modification time, so
each run rebuilds the workspace's own crates whatever the cache holds: their
artifacts only make the cache slower to restore. A new cache entry also
starts from an older one, so the artifacts of every dependency version built
since would pile up in it. This keeps in target/debug only the artifacts of
the registry and git crates the workspace's test build uses, or with --build
those its plain build uses: the two need some crates with other features.

CI runs it after a job's builds, before a new cache entry is saved.
Usage: python3 scripts/prune_ci_cache.py [--build]
"""

import json
import subprocess
import sys
from pathlib import Path

from sweep_target import LOCKS, remove, size, sweep, unit_hashes


def main():
    command = ["build"] if sys.argv[1:] == ["--build"] else ["test", "--no-run"]
    # Each run writes its own compile timings report.
    timings = Path("target/cargo-timings")
    if timings.is_dir():
        remove(timings)
    build = subprocess.run(
        ["cargo", *command, "--workspace", "--locked", "--message-format=json"],
        stdout=subprocess.PIPE,
        text=True,
    )
    if build.returncode:
        print("Build artifacts kept: the build failed.", file=sys.stderr)
        # The test job saves what a failed run built under a key of its own.
        # The build job has only the real key, so it must save nothing.
        return build.returncode if command == ["build"] else 0
    kept = set()
    for line in build.stdout.splitlines():
        message = json.loads(line) if line.startswith("{") else {}
        if message.get("reason") in ("compiler-artifact", "build-script-executed") and not message[
            "package_id"
        ].startswith("path+"):
            kept |= unit_hashes(message)
    debug = Path("target/debug")
    before = size(debug)
    sweep(debug, kept)
    # Only the workspace's own crates are copied out under plain names.
    for path in debug.iterdir():
        if path.is_file() and path.name not in LOCKS:
            remove(path)
    print(f"target/debug: {before / 1024**3:.2f} GiB, now {size(debug) / 1024**3:.2f} GiB.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
