#!/usr/bin/env python3
"""Play one clip in each of the given loops, one after another, and tell what came of it:

    run.py PROGRAM READY OUT WAY CLIP LOOP...

The program measures its page and its loop. From outside come its memory with that of
WebKit's processes, one second of the sound and two pictures of the window. PROGRAM, WAY,
LOOP and TRIAL_BRIEF are as in src/main.rs; a display and D-Bus have to be there. With
TRIAL_ACCELERATED set nothing asks for drawing without a graphics card, as on a person's
machine.
"""
import array
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import threading
import time

sys.path[:0] = [str(Path(__file__).resolve().parents[2] / "scripts" / part) for part in ("", "pictures")]
from linux_smoke import terminate_processes, wait_for
from window import window_manager

PROGRAM, READY, OUT, WAY, CLIP = sys.argv[1:6]
LOOPS, OUT, MIB = sys.argv[6:], Path(OUT), 2**20
BRIEF = "TRIAL_BRIEF" in os.environ
OUT.mkdir(parents=True, exist_ok=True)


def read(path):
    try:
        return Path(path).read_text()
    except OSError:
        return ""


def family(pid):
    """The program and all it started, with their names."""
    parents, names = {}, {}
    for entry in os.listdir("/proc"):
        stat = read(f"/proc/{entry}/stat") if entry.isdigit() else ""
        if stat:
            names[int(entry)] = stat[stat.index("(") + 1:stat.rindex(")")]
            parents[int(entry)] = int(stat[stat.rindex(")") + 2:].split()[1])
    mine = {pid}
    while more := {child for child, parent in parents.items() if parent in mine} - mine:
        mine |= more
    return {each: names[each] for each in mine if each in names}


def sample(pid):
    """Its processes, their memory by its fair share, and the shared memory of the machine,
    where temporary files in WebKit's sandbox are too."""
    names, used, unread = family(pid), 0, 0
    for each in names:
        share = re.search(r"^Pss:\s+(\d+)", read(f"/proc/{each}/smaps_rollup"), re.M)
        used += int(share[1]) * 1024 if share else 0
        unread += not share
    shared = int(re.search(r"^Shmem:\s+(\d+)", read("/proc/meminfo"), re.M)[1]) * 1024
    return dict(unix=time.time() * 1000, names=sorted(names.values()), used=used, unread=unread, shared=shared)


def loudness(env):
    """How loud one second of what the sink gets is, as a part of the loudest there can be."""
    recorder = subprocess.Popen(["parec", "--device=trial.monitor", "--raw", "--format=s16le", "--rate=48000", "--channels=1"],
                                stdout=subprocess.PIPE, env=env)
    try:
        sound = array.array("h", recorder.stdout.read(96_000))
        return (sum(each * each for each in sound) / len(sound)) ** 0.5 / 32768
    finally:
        terminate_processes(recorder)


def play(loop, env):
    name = f"{WAY}-{CLIP}-{loop}"
    events, samples, seen = [], [], {}
    with (OUT / f"{name}.err").open("w") as errors:
        child = subprocess.Popen([PROGRAM, READY, WAY, loop, CLIP], stdout=subprocess.PIPE, stderr=errors, text=True, env=env)

    def follow():
        for line in child.stdout:
            print(f"  {name}: {line.rstrip()}", flush=True)
            events.append(json.loads(line))
            # Whether or not a picture is ever told of.
            if events[-1]["name"] == ("there" if WAY == "blob" else "can") and "early" not in seen:
                seen["early"] = True
                threading.Timer(3, picture, ["early"]).start()
            if events[-1]["name"] == "first":
                threading.Timer(3, look).start()

    def picture(when):
        subprocess.run(["import", "-window", "root", str(OUT / f"{name}-{when}.png")], env=env, timeout=20)

    def look():
        """In the middle of the seconds of playing."""
        picture("playing")
        try:
            seen["sound"] = loudness(env)
        except Exception as error:
            seen["sound"] = str(error)

    follower = threading.Thread(target=follow)
    follower.start()
    end = time.monotonic() + 130
    while child.poll() is None and time.monotonic() < end:
        samples.append(sample(child.pid))
        time.sleep(0.2)
    terminate_processes(child)
    follower.join(5)
    row = summary(events, samples, seen)
    row["code"] = child.returncode
    (OUT / f"{name}.json").write_text(json.dumps(dict(row=row, events=events, samples=samples), indent=1))
    return row


def summary(events, samples, seen):
    def said(name):
        return next((event for event in events if event["name"] == name), None)

    row, faults = {}, []
    opening, first, there, played, turns, closing, closed, hung = map(said, (
        "opening", "first", "there", "played", "turns", "closing", "closed", "closed while it hangs"))
    row["why it broke"] = "; ".join(event["why"] for event in events if event["name"] in ("broken", "play was refused", "unread")) or "-"
    for name in ("loadedmetadata", "playing", "timeupdate"):
        if event := said(name):
            row[f"{name}, ms"] = round(event["at"] - opening["unix"])
    if compared := said("compared"):
        row["the blob is the file"] = compared["same"]
    if (broken := said("broken")) and "time" in broken:
        row["when it broke: place, state, pictures"] = f"{broken['time']:.2f} s, {broken['ready']}, {broken.get('pictures')}"
    if first:
        row["first told by"] = first["by"]
        row["first picture, ms"] = round(first["at"] - opening["unix"])
    if there:
        row["file all there, ms"] = round(there["at"] - opening["unix"])
    if played:
        row["came against the clock, %"] = round(100 * played["came"] / played["clock"], 1)
        row["pictures shown / dropped"] = f"{played.get('shown')} / {played.get('dropped')}"
        row["dropped, %"] = round(100 * (played.get("dropped") or 0) / max(played.get("shown") or 0, 1), 1)
        row["waits"] = played["waits"]
        if row["came against the clock, %"] < 95:
            faults.append("falls behind the clock")
    else:
        faults.append("does not play")
    ranges = [event["range"] for event in events if event["name"] == "asked for"]
    if ranges:
        row["requests for the file"] = len(ranges)
        row["without a range"] = ranges.count(None)
    seeks = [event for event in events if event["name"] == "seek"]
    row["seeks, ms"] = ", ".join(f"{seek['took']:.0f}" + ("!" if "why" in seek else "") for seek in seeks) or "-"
    if any(seek["took"] > 3000 or "why" in seek for seek in seeks) or played and len(seeks) < 4 and not BRIEF:
        faults.append("a seek over 3 s")
    if turns:
        row["longest turn / gap, ms"] = f"{turns['longest']:.1f} / {turns['gap']:.1f}"
        row["turns over 50 ms"] = turns["over 50 ms"]
        if turns["longest"] > 100:
            faults.append("a turn over 100 ms")
    if opening and closing:
        before = [each for each in samples if each["unix"] < opening["unix"]][-1]
        during = [each for each in samples if opening["unix"] <= each["unix"] < closing["unix"]]
        top = max(during, key=lambda each: each["used"])
        row["memory before / highest, MiB"] = f"{before['used'] / MIB:.0f} / {top['used'] / MIB:.0f}"
        row["shared memory grew by, MiB"] = round((max(each["shared"] for each in during) - before["shared"]) / MIB)
        row["processes not readable"] = max(each["unread"] for each in during)
        row["sandboxed"] = "bwrap" in top["names"]
        later = [each for each in samples if each["unix"] > closing["unix"]]
        for after in (2, 5):
            then = next((each for each in later if each["unix"] >= closing["unix"] + after * 1000), None)
            row[f"memory {after} s after closing, MiB"] = then and round(then["used"] / MIB)
        ended = next((each for each in later if not any("WebKitWeb" in name for name in each["names"])), None)
        row["page's process ended after, ms"] = ended and round(ended["unix"] - closing["unix"])
        if WAY == "blob" and top["used"] - before["used"] > 2 * said("ready")["bytes"]:
            faults.append("over twice the file in memory")
        if not ended and not BRIEF:
            faults.append("the page's process stays")
    for name, event in (("closing, ms", closed), ("closing while a read hangs, ms", hung)):
        if event:
            row[name] = round(event["all"], 1)
            if event["all"] > 1000 or not event["reader"]:
                faults.append(f"{name.removesuffix(', ms')} over 1 s or the reader stays")
    row["sound"] = f"{seen['sound']:.4f}" if isinstance(seen.get("sound"), float) else seen.get("sound", "-")
    if played and not (isinstance(seen.get("sound"), float) and seen["sound"] > 0.001):
        faults.append("silent")
    row["faults"] = faults
    return row


environment = json.loads(Path(READY).read_text())["environment"]
with tempfile.TemporaryDirectory(prefix="r-", dir="/tmp") as runtime:
    env = {**os.environ, **environment, "XDG_RUNTIME_DIR": runtime}
    if "TRIAL_ACCELERATED" in env:
        env.pop("LIBGL_ALWAYS_SOFTWARE", None)
    with (OUT / "sound.txt").open("w") as log:
        sound = subprocess.Popen(["pulseaudio", "-n", "--daemonize=no", "--exit-idle-time=-1", "-L", "module-native-protocol-unix",
                                  "-L", "module-null-sink sink_name=trial"], env=env, stdout=log, stderr=log)
    try:
        wait_for(lambda: subprocess.run(["pactl", "info"], env=env, capture_output=True).returncode == 0, "sound", 20)
        with window_manager(env, OUT):
            rows = {loop: play(loop, env) for loop in LOOPS}
    finally:
        terminate_processes(sound)

if WAY != "can":
    own = rows.get("own", {}).get("dropped, %")
    for loop, row in rows.items():
        if own == 0 and row.get("dropped, %", 0) > 5:
            row["faults"].append("drops pictures where GTK's own loop drops none")
    names = list(dict.fromkeys(name for row in rows.values() for name in row))
    print(f"\n{WAY}, {CLIP}".ljust(36) + "".join(f"{loop if loop == 'own' else loop + ' ms':>24}" for loop in rows))
    for name in names:
        if name not in ("faults", "why it broke"):
            print(name.ljust(35) + "".join(f"{str(row.get(name, '-')):>24}" for row in rows.values()))
    for loop, row in rows.items():
        print(f"{loop}: {'; '.join(row['faults']) or 'no fault'}; broke: {row['why it broke']}")
