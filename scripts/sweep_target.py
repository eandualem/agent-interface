#!/usr/bin/env python3
"""Run the checks every commit needs, keeping only the build they used.

Cargo keeps every artifact it has ever built, so a checkout's target/ grows
without limit. This runs `cargo fmt --check`, `cargo clippy --all-targets
-- -D warnings`, builds the tests and `cargo build`, notes every artifact
cargo reports for them, whether it was rebuilt or still fresh, and removes
every other hashed artifact from target/debug. That keeps exactly the latest
build warm. Of the object files rustc leaves in target/debug/deps, it keeps
those a unit's output names: each rebuild of a unit writes a new set under
the same hash. It removes target/debug/incremental once that passes 1 GiB,
which keeps target/ within 5 GB, and names Zig's cache in .native/zig-cache
once that passes 2 GiB.
Every step builds Ghostty's core with LIBGHOSTTY_VT_SYS_OPTIMIZE=ReleaseSafe
unless the environment sets another mode. Then it runs the tests with
`cargo nextest run`, whose result is the script's. Nextest runs each test in
a process of its own and stops one that runs past the limit in
.config/nextest.toml, so a hung test cannot hold target/ and the builds
waiting for it. A tmux server that a stopped test leaves behind is stopped
by the next test run's first server. The workspace has no doc tests, which
nextest does not run.

Arguments after `--` go to `cargo nextest run`, such as a test name filter.
Nothing is removed when a step before the tests fails, since what failed to
build was not reported, or when target/ lies outside the checkout, where
another checkout's build may share it.

Usage: python3 scripts/sweep_target.py [-- TEST ARGS]
"""

import fcntl
import filecmp
import json
import mmap
import os
import re
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

# A unit's metadata hash, as cargo writes it after the unit's name.
HASH = re.compile(r"-([0-9a-f]{16})(?=\.|$)")
INCREMENTAL_LIMIT = 1024**3
ZIG_CACHE_LIMIT = 2 * 1024**3
SWEPT = ("deps", ".fingerprint", "build", "examples")
LOCKS = (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock")


def unit_hashes(message):
    """The unit hashes in the paths a cargo message names."""
    paths = list(message.get("filenames") or [])
    for key in ("executable", "out_dir"):
        if message.get(key):
            paths.append(message[key])
    return {
        match.group(1)
        for path in paths
        for part in Path(path).parts
        if (match := HASH.search(part))
    }


def copied_hashes(message):
    """The hash of an artifact cargo copied out under a plain name, such as
    the app's binary, found as the hashed file beside it or in deps/ with
    the same content. Cargo reports only the plain name."""
    found = set()
    if message.get("reason") != "compiler-artifact":
        return found
    for name in message.get("filenames") or []:
        path = Path(name)
        if HASH.search(path.name) or not path.is_file():
            continue
        stem = path.name.replace("-", "_")
        for folder in (path.parent / "deps", path.parent):
            if not folder.is_dir():
                continue
            for candidate in folder.iterdir():
                match = HASH.search(candidate.name)
                if (
                    match
                    and candidate.name == f"{stem}-{match.group(1)}"
                    and candidate.is_file()
                    and candidate.stat().st_size == path.stat().st_size
                    and filecmp.cmp(candidate, path, shallow=False)
                ):
                    found.add(match.group(1))
    return found


def unused(entries, hashes):
    """The entries no unit of the latest build owns."""
    for entry in entries:
        match = HASH.search(entry)
        if match and match.group(1) not in hashes:
            yield entry


def unnamed_objects(deps):
    """The object files in deps/ that their unit's output does not name.

    Rustc names a unit's object files after the invocation that wrote them,
    so a rebuilt unit leaves the previous set beside the new one, under the
    same hash. The unit's library or executable names the object files of
    the build it came from, which a debugger still reads for an executable.
    A unit whose output names none of its object files, or cannot be read,
    keeps them all.
    """
    objects, outputs = {}, {}
    for entry in deps.iterdir():
        if match := HASH.search(entry.name):
            kind = objects if entry.name.endswith(".rcgu.o") else outputs
            kind.setdefault(match.group(1), []).append(entry)
    for unit, entries in objects.items():
        pattern = re.compile(rb"-%s\.[\w.-]+?\.rcgu\.o" % unit.encode())
        named = set()
        try:
            for output in outputs.get(unit, ()):
                if not output.is_file() or not output.stat().st_size:
                    continue
                with open(output, "rb") as handle:
                    with mmap.mmap(handle.fileno(), 0, access=mmap.ACCESS_READ) as data:
                        named.update(name.decode() for name in pattern.findall(data))
        except (OSError, ValueError):
            continue
        unnamed = [e for e in entries if e.name[e.name.index(f"-{unit}") :] not in named]
        if len(unnamed) < len(entries):
            yield from unnamed


def take_locks(debug):
    """Cargo's locks on the build directory, or None while a build holds one."""
    held = []
    for name in LOCKS:
        if not (debug / name).exists():
            continue
        handle = open(debug / name, "a")
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            handle.close()
            for other in held:
                other.close()
            return None
        held.append(handle)
    return held


def written_since(debug, moment):
    """Whether anything swept was written after `moment`, by another build."""
    return any(
        entry.lstat().st_mtime > moment
        for folder in SWEPT
        if (debug / folder).is_dir()
        for entry in (debug / folder).iterdir()
    )


def size(path):
    if path.is_symlink() or path.is_file():
        return path.lstat().st_size
    return sum(size(child) for child in path.iterdir()) if path.is_dir() else 0


def remove(path):
    if path.is_dir() and not path.is_symlink():
        shutil.rmtree(path)
    else:
        path.unlink()


def stop_group(process, first):
    """Send `first` to the process group `process` leads, then SIGKILL to
    whatever of it is still running 30 seconds later."""
    try:
        os.killpg(process.pid, first)
        try:
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                time.sleep(0.2)
                # An exited leader counts until it is reaped.
                process.poll()
                os.killpg(process.pid, 0)
        except KeyboardInterrupt:
            pass
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


def stop_nextest(process):
    """Ask nextest to stop. It runs each test in a process group of its own,
    signals those groups itself and kills them on a second request, so a
    further interrupt is passed on to it. Then whatever is left in nextest's
    own group, such as a cargo build it started, is stopped; a nextest still
    running a minute later is killed with it."""
    deadline = time.monotonic() + 60
    request = True
    while True:
        try:
            if request:
                request = False
                os.kill(process.pid, signal.SIGTERM)
            if process.poll() is not None or time.monotonic() >= deadline:
                break
            time.sleep(0.2)
        except KeyboardInterrupt:
            request = True
        except ProcessLookupError:
            break
    while True:
        try:
            stop_group(process, signal.SIGTERM)
            return
        except KeyboardInterrupt:
            pass


def run(command, hashes, tests=False):
    """Run one cargo step, showing its output, and note what it built.
    Tests run in a process group of their own; an interrupt asks nextest
    to stop them."""
    if not tests:
        return note(subprocess.Popen(command, stdout=subprocess.PIPE, text=True), hashes)

    process = None
    interrupted = False

    def cancel(number, frame):
        nonlocal interrupted
        interrupted = True
        if process is not None:
            raise KeyboardInterrupt

    previous = {}
    try:
        for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            previous[number] = signal.signal(number, cancel)
        process = subprocess.Popen(command, start_new_session=True)
        if interrupted:
            raise KeyboardInterrupt
        return process.wait()
    except BaseException:
        if process is not None:
            stop_nextest(process)
        raise
    finally:
        for number, handler in previous.items():
            signal.signal(number, handler)


def note(process, hashes):
    for line in process.stdout:
        try:
            message = json.loads(line)
        except ValueError:
            message = None
        if not isinstance(message, dict) or "reason" not in message:
            sys.stdout.write(line)
        elif message["reason"] == "compiler-message":
            sys.stdout.write(message["message"].get("rendered") or "")
        elif message["reason"] in ("compiler-artifact", "build-script-executed"):
            hashes |= unit_hashes(message) | copied_hashes(message)
    return process.wait()


def main(test_args):
    # The documented mode for development checks, as CI uses: Zig's Debug
    # mode makes the bulk-output tests several times slower.
    os.environ.setdefault("LIBGHOSTTY_VT_SYS_OPTIMIZE", "ReleaseSafe")
    if subprocess.run(["cargo", "nextest", "--version"], capture_output=True).returncode:
        print("Install cargo-nextest first: cargo install cargo-nextest --locked", file=sys.stderr)
        return 1
    json_output = "--message-format=json-diagnostic-rendered-ansi"
    steps = [
        ["cargo", "fmt", "--check"],
        ["cargo", "clippy", "--all-targets", json_output, "--", "-D", "warnings"],
        # The test binaries nextest runs, built here so their artifacts are kept.
        ["cargo", "test", "--no-run", json_output],
        ["cargo", "build", json_output],
    ]
    hashes = set()
    for step in steps:
        print("+", " ".join(step), flush=True)
        if code := run(step, hashes):
            print("Nothing removed: a step failed.", file=sys.stderr)
            return code
    collected = time.time()
    metadata = json.loads(
        subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps"])
    )
    root = Path(metadata["workspace_root"]).resolve()
    target = Path(metadata["target_directory"]).resolve()
    if root not in target.parents:
        print(f"Nothing removed: {target} lies outside this checkout.", file=sys.stderr)
        return run(["cargo", "nextest", "run", *test_args], hashes, tests=True)
    debug = target / "debug"
    held = take_locks(debug)
    if held is not None and written_since(debug, collected):
        for handle in held:
            handle.close()
        held = None
    if held is None:
        print("Nothing removed: another build is using target/.", file=sys.stderr)
    else:
        freed = 0
        for folder in SWEPT:
            if (debug / folder).is_dir():
                for entry in unused(sorted(p.name for p in (debug / folder).iterdir()), hashes):
                    path = debug / folder / entry
                    freed += size(path)
                    remove(path)
        deps = debug / "deps"
        for path in list(unnamed_objects(deps)) if deps.is_dir() else ():
            # An object file the incremental cache also links frees nothing.
            if path.stat().st_nlink == 1:
                freed += size(path)
            remove(path)
        incremental = debug / "incremental"
        if size(incremental) > INCREMENTAL_LIMIT:
            freed += size(incremental)
            shutil.rmtree(incremental)
        for handle in held:
            handle.close()
        print(f"Removed {freed / 1024**3:.1f} GiB. target/ is {size(target) / 1024**3:.1f} GiB.")
        # Zig's cache for Ghostty's core, kept outside target/ by
        # .cargo/config.toml. A release build or another target directory
        # may be using it without holding these locks, so it is only named.
        zig_cache = root / ".native" / "zig-cache"
        if size(zig_cache) > ZIG_CACHE_LIMIT:
            print(f"{zig_cache} is {size(zig_cache) / 1024**3:.1f} GiB: "
                  "remove it when no build is running.")
    command = ["cargo", "nextest", "run", *test_args]
    print("+", " ".join(command), flush=True)
    return run(command, hashes, tests=True)


if __name__ == "__main__":
    args = sys.argv[1:]
    sys.exit(main(args[1:] if args[:1] == ["--"] else args))
