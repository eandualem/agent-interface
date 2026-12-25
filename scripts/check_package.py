#!/usr/bin/env python3
"""Check a finished Mac package as a person gets it, unpacked: check_package.py ARCHIVE."""

import json
import os
from pathlib import Path
import platform
import stat
import subprocess
import sys
import tempfile

PARTS = json.loads((Path(__file__).resolve().parent.parent / "packaging/tmux/sources.json").read_text())


def need(holds, words):
    if not holds:
        raise SystemExit("The package: " + words)


def main(archive):
    with tempfile.TemporaryDirectory() as folder:
        os.umask(0o022)
        subprocess.run(["tar", "-xzf", archive, "-C", folder], check=True)
        app = Path(folder, "Agent Interface.app")
        tmux = app / "Contents/Helpers/tmux"
        need(tmux.is_file(), "it brings no tmux.")
        mode = stat.S_IMODE(tmux.stat().st_mode)
        need(mode == 0o755, f"its tmux has mode {mode:o}, not 755.")
        notices = (app / "Contents/Resources/NATIVE-LICENSES.txt").read_text()
        for part in PARTS:
            need(f"{part['name']} {part['version']}\n{part['url']}\n" in notices, f"the licence of {part['name']} is missing.")
        need(platform.system() == "Darwin", "whether its tmux runs and is signed can only be seen on a Mac.")
        subprocess.run(["codesign", "--verify", "--strict", "--deep", app], check=True)
        said = subprocess.run([tmux, "-V"], stdout=subprocess.PIPE, text=True, timeout=60, check=True).stdout.strip()
        version = next(part["version"] for part in PARTS if part["name"] == "tmux")
        need(said == f"tmux {version}", f"its tmux says that it is {said}.")
        print(f"{said} in {Path(archive).name}, {Path(archive).stat().st_size} bytes")


if len(sys.argv) != 2:
    raise SystemExit(__doc__)
main(sys.argv[1])
