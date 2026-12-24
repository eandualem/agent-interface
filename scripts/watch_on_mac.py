#!/usr/bin/env python3
"""Test and measure on a Mac how Code follows a worktree, with one command.

    python3 scripts/watch_on_mac.py [--other COMMIT]

It builds first. Then it runs the tests that need a Mac and the bench of the
watch, one after another, and goes on if one fails. That is reckoned to take 75
seconds after the build, and it ends by itself after 290. With another commit
the bench compares the two, and builds the same bench of that one in a worktree
and a target folder of its own.

What stays behind is what Cargo and Zig built, in target/ and .native/ of this
checkout, and the objects of the other commit if they had to be fetched. The
temporary folder goes with all in it, that worktree and what was built of it, also
after an error or Ctrl-C. The build does not begin if the disk has clearly too
little room for it.

It prints a key and its value on each line, and ends with the code of the first
step that failed.
"""

import argparse
import filecmp
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GB = 1000**3
# The room the builds need by themselves. What is built already is not taken off,
# as it can be of other settings, and then these come on top of it. Reckoned and
# not measured: sweep_target.py keeps target/ within 5 GB with more builds than
# these and 1 GB of caches they do without, so 4 for target/, 1 for the terminal's
# core in .native/, 1 for the bench of another commit, and 1 for the bench's files
# and whoever writes meanwhile. What the first run prints as built_gb puts it right.
ROOM = 7 * GB
# As CI builds its tests, unless the environment says otherwise: no line tables, no
# caches for a next build, and the terminal's core as it is mostly built already.
# The bench is a release build and has none of these.
AS_CI = {
    "CARGO_PROFILE_DEV_DEBUG": "false",
    "CARGO_INCREMENTAL": "0",
    "LIBGHOSTTY_VT_SYS_OPTIMIZE": "ReleaseSafe",
}
# For all steps together, without the build, in seconds.
MOST = 290
# The code of a step that did not end in time.
OVER = 124
# Between asking a step to end and ending it.
SECONDS_TO_END = 3

NATIVE = "agent-interface-native-fs"
CODE = "agent-interface-code"
APP = "agent-interface-app"
FOLDERS = {NATIVE: "crates/native-fs", CODE: "crates/code", APP: "crates/app"}

# The tests that have to be there, by the file they stand in. A filter that fits
# nothing would pass.
TESTS = [
    (NATIVE, "src/fsevents/tests.rs", "fsevents::tests::"),
    (CODE, "src/watch/tests.rs", "watch::tests::"),
    (CODE, "src/watch/rules/tests.rs", "watch::rules::tests::"),
    (APP, "src/desktop/views/code/watch/tests.rs", "desktop::views::code::watch::tests::"),
]
# More of these at once than a process may watch worktrees, so it runs alone.
MANY = "watch::tests::a_watch_dropped_at_once_leaves_nothing_behind"


def names_in(source: str) -> list[str]:
    """The tests of a file that are built on a Mac."""
    found = re.findall(r"((?:#\[[^\]]*\]\s*)+)(?:async\s+)?fn\s+(\w+)", source)
    is_test = re.compile(r"#\[(?:\w+::)?test\b")
    return [
        name
        for attributes, name in found
        if is_test.search(attributes) and 'target_os = "linux"' not in attributes
    ]


def built(arguments: list[str], folder: Path) -> str:
    """Build one program with Cargo, and give its path."""
    command = ["cargo", *arguments, "--locked", "--message-format=json-render-diagnostics"]
    print("building", " ".join(command))
    output = subprocess.run(
        command,
        cwd=folder,
        env=AS_CI | os.environ,
        stdout=subprocess.PIPE,
        check=True,
        text=True,
    )
    programs = []
    for line in output.stdout.splitlines():
        message = json.loads(line) if line.startswith("{") else {}
        if message.get("reason") == "compiler-artifact" and message.get("executable"):
            programs.append(message["executable"])
    if len(programs) != 1:
        sys.exit(f"one program expected, not {programs}")
    return programs[0]


def bench(tree: Path, *more: str) -> str:
    example = ["build", "--release", "-p", CODE, "--example", "watch_bench", *more]
    return built(example, tree)


def git(*arguments: str, check: bool = True) -> int:
    return subprocess.run(["git", *arguments], cwd=ROOT, check=check).returncode


def bench_of(commit: str, folder: Path) -> str:
    """The bench of another commit, built in `folder` alone. To Cargo the crates of
    two checkouts are the same ones, and it goes by the time of their files. In one
    target folder it could take what is of this commit for what is of the other."""
    if git("cat-file", "-e", f"{commit}^{{commit}}", check=False) != 0:
        git("fetch", "-q", "origin", commit)
    tree = folder / "tree"
    try:
        git("worktree", "add", "-q", "--detach", str(tree), commit)
        return bench(tree, "--target-dir", str(folder / "target"))
    finally:
        if tree.exists():
            git("worktree", "remove", "--force", str(tree), check=False)


def size(folder: Path) -> int:
    """The bytes on disk of all in a folder. A file with two names counts once."""
    found = {}
    for path, _, names in os.walk(folder):
        for name in names:
            try:
                entry = os.lstat(os.path.join(path, name))
            except FileNotFoundError:
                continue
            found[entry.st_dev, entry.st_ino] = entry.st_blocks * 512
    return sum(found.values())


def say_room(when: str, target: Path) -> int:
    """The free bytes where Cargo builds, where Zig does, which is in the checkout, and
    where what is temporary goes. These can be three disks. Gives the smallest."""
    # It may not be there yet.
    while not target.exists():
        target = target.parent
    room = []
    places = {"target": target, "checkout": ROOT, "temporary": tempfile.gettempdir()}
    for name, folder in places.items():
        room.append(shutil.disk_usage(folder).free)
        print(f"disk_free_gb.{when}.{name} {room[-1] / GB:.1f}")
    return min(room)


def said(command: list[str], end: float) -> str:
    """What a short command prints. An error if the time is over before it ends."""
    left = max(0, end - time.monotonic())
    output = subprocess.run(
        command, stdout=subprocess.PIPE, check=True, text=True, timeout=left
    )
    return output.stdout


def missing(programs: dict[str, str], end: float) -> list[str]:
    """The tests that stand in a file and not in the program built of it."""
    absent = []
    for package, file, prefix in TESTS:
        source = (ROOT / FOLDERS[package] / file).read_text()
        listed = said([programs[package], "--list"], end)
        there = {line.removesuffix(": test") for line in listed.splitlines()}
        expected = [prefix + name for name in names_in(source)]
        print(f"tests_expected.{prefix}", len(expected))
        absent += [name for name in expected if name not in there]
        if not expected:
            absent.append(f"{prefix}*")
    return absent


def run(command: list[str], folder: Path, end: float) -> int:
    """Run one program until it ends or the time is over. Only this one is ended."""
    if time.monotonic() >= end:
        print("not_begun", " ".join(command))
        return OVER
    child = subprocess.Popen(command, cwd=folder, stdin=subprocess.DEVNULL)
    try:
        return child.wait(end - time.monotonic())
    except subprocess.TimeoutExpired:
        print("time_is_over", " ".join(command))
        return OVER
    finally:
        # Also after an error or Ctrl-C it does not outlive this.
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(SECONDS_TO_END)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--other", metavar="COMMIT", help="compared with this one")
    other = parser.parse_args().other
    if sys.platform != "darwin":
        sys.exit("this needs a Mac")
    # So that what is printed here and by the steps comes in the order it happens.
    sys.stdout.reconfigure(line_buffering=True)
    # As Ctrl-C does it, so that what is temporary goes then too.
    for asked in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(asked, lambda number, _: sys.exit(128 + number))

    metadata = ["cargo", "metadata", "--no-deps", "--locked", "--format-version", "1"]
    metadata = subprocess.run(metadata, cwd=ROOT, stdout=subprocess.PIPE, check=True).stdout
    target = Path(json.loads(metadata)["target_directory"])
    built_in = {"target": target, "native": ROOT / ".native"}
    there = {name: size(path) for name, path in built_in.items()}
    if say_room("before_build", target) < ROOM:
        sys.exit(
            f"Too little room: the builds are reckoned to need {ROOM / GB:.0f} GB, also "
            "where something is built already, and as much for what is temporary."
        )

    with tempfile.TemporaryDirectory(prefix="watch-on-mac.") as folder:
        programs = {
            package: built(["test", "--no-run", "--lib", "-p", package], ROOT)
            for package in FOLDERS
        }
        benches = [bench(ROOT)]
        if other:
            benches.append(bench_of(other, Path(folder)))
            if filecmp.cmp(*benches, shallow=False):
                sys.exit(f"The bench of {other} is the same program as this one's.")
        for name, path in built_in.items():
            print(f"built_gb.{name} {(size(path) - there[name]) / GB:.1f}")
        print(f"built_gb.temporary {size(Path(folder)) / GB:.1f}")
        say_room("after_build", target)
        begun = time.monotonic()
        end = begun + MOST
        try:
            for command in (["uname", "-m"], ["sw_vers", "-productVersion"]):
                print("mac", said(command, end).strip())
            absent = missing(programs, end)
        except subprocess.TimeoutExpired as late:
            print("time_is_over", late.cmd)
            return OVER
        print("tests_absent", " ".join(absent) or "none")

        alone = [MANY, "--exact", "--test-threads=1", "--nocapture"]
        others = ["watch::", "--skip", MANY, "--test-threads=8", "--nocapture"]
        steps = {
            "fsevents": (NATIVE, [programs[NATIVE], "fsevents::", "--nocapture"]),
            "watch_many": (CODE, [programs[CODE], *alone]),
            "watch": (CODE, [programs[CODE], *others]),
            "app_watch": (
                APP,
                [programs[APP], "desktop::views::code::watch::", "--nocapture"],
            ),
            "bench": (CODE, [benches[0], "--mac-run", *benches[1:]]),
        }
        codes = {}
        for name, (package, command) in steps.items():
            print("step", name)
            before = time.monotonic()
            codes[name] = run(command, ROOT / FOLDERS[package], end)
            print(f"seconds_{name} {time.monotonic() - before:.1f}")
        for name, code in codes.items():
            print(f"exit_{name}", code)
        print(f"seconds_all {time.monotonic() - begun:.1f}")
        say_room("at_the_end", target)
    if absent:
        return 1
    return next((abs(code) for code in codes.values() if code != 0), 0)


if __name__ == "__main__":
    sys.exit(main())
