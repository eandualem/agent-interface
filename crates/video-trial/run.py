#!/usr/bin/env python3
"""Play one clip in each of the given loops, one after another, and tell what came of it:

    run.py PROGRAM READY OUT WAY CLIP LOOP...

The program measures its page and its loop. From outside come its memory with that of
WebKit's processes, one second of the sound and pictures of the window, one of them after
each seek. PROGRAM, WAY and LOOP are as in src/main.rs; a display and D-Bus have to be
there.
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
            if events[-1]["name"] == "first":
                threading.Timer(2, look).start()
            # The clip's own clock in this picture says whether the seek came to its place.
            if events[-1]["name"] == "look":
                seen["looks"] = seen.get("looks", 0) + 1
                threading.Thread(target=picture, args=[f"seek-{seen['looks']}"]).start()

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
    opening, first, played, turns, closing, closed, hung = map(said, (
        "opening", "first", "played", "turns", "closing", "closed", "closed while it hangs"))
    row["why it broke"] = "; ".join(event["why"] for event in events if event["name"] in ("broken", "play was refused", "unread")) or "-"
    if there := said("there"):
        row["file all there, ms"] = round(there["at"] - opening["unix"])
    if made := said("made"):
        row["address made, ms"] = round(made["at"] - opening["unix"])
        row["address, MiB"] = made.get("length") and round(made["length"] / MIB, 1)
        row["page stood still for it, ms"] = round(made["stood"])
    for name in ("loadedmetadata", "playing"):
        if event := said(name):
            row[f"{name}, ms"] = round(event["at"] - opening["unix"])
    if (broken := said("broken")) and "time" in broken:
        row["when it broke: place, state, pictures"] = f"{broken['time']:.2f} s, {broken['ready']}, {broken.get('pictures')}"
    if first:
        for name, what in (("first picture", "picture"), ("time goes on after", "time")):
            row[f"{name}, ms"] = first[what] and round(first[what] - opening["unix"])
        row["page stood still till then, ms"] = round(first["stood"])
    if played:
        row["came against the clock, %"] = round(100 * played["came"] / played["clock"], 1)
        row["pictures shown / dropped"] = f"{played.get('shown')} / {played.get('dropped')}"
        row["dropped, %"] = round(100 * (played.get("dropped") or 0) / max(played.get("shown") or 0, 1), 1)
        row["waits"] = played["waits"]
        if row["came against the clock, %"] < 95:
            faults.append("falls behind the clock")
    else:
        faults.append("does not play")
    asks = [event for event in events if event["name"] == "asked for"]
    if asks:
        row["requests for the file"] = len(asks)
    for ask in asks:
        pieces = [event for event in events if event["name"] == "piece" and event["of"] == ask["of"]]
        # The first ones go where they are kept ready. From then on each is asked for when one was taken.
        if closing and len(pieces := [each for each in pieces if each["unix"] < closing["unix"]][3:]) > 2:
            speed = (pieces[-1]["from"] - pieces[0]["from"]) / MIB / (pieces[-1]["unix"] - pieces[0]["unix"]) * 1000
            row[f"request {ask['of']}: from MiB, MiB/s"] = f"{int(re.search(r'[0-9]+', ask['range'] or '0')[0]) / MIB:.1f}, {speed:.2f}"
    if pipe := said("a pipe"):
        row["the pipe holds, KiB"] = pipe["holds"] // 1024
    if full := said("a full pipe"):
        row["writers waiting when it closes"] = full["writers"]
    seeks, looks = ([event for event in events if event["name"] == name] for name in ("seek", "look"))
    for number, seek in enumerate(seeks, 1):
        times = [seek[what] for what in ("seeked", "picture", "time")]
        row[f"seek {number}: seeked/picture/time, ms"] = " / ".join("never" if time is None else f"{time:.0f}" for time in times)
        if any(time is None or time > 3000 for time in times):
            faults.append(f"seek {number} over 3 s")
    if played and len(seeks) < 4:
        faults.append(f"{len(seeks)} of 4 seeks")
    row["seeks to, s"] = ", ".join(f"{seek['to']:.1f}" for seek in seeks) or "-"
    row["the clip's clocks should show"] = ", ".join(f"{look['time']:.1f}" for look in looks) or "-"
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
        # The program goes on after closing only for a stream.
        for after in (2, 5) if WAY != "data" else ():
            then = next((each for each in later if each["unix"] >= closing["unix"] + after * 1000), None)
            row[f"memory {after} s after closing, MiB"] = then and round(then["used"] / MIB)
        ended = next((each for each in later if not any("WebKitWeb" in name for name in each["names"])), None)
        if WAY != "data":
            row["page's process ended after, ms"] = ended and round(ended["unix"] - closing["unix"])
            if not ended:
                faults.append("the page's process stays")
    for name, event in (("closing, ms", closed), ("closing while a read hangs, ms", hung)):
        if event:
            row[name] = round(event["all"], 1)
            if event["all"] > 1000 or not event["reader"] or event["writers"]:
                faults.append(f"{name.removesuffix(', ms')} over 1 s, or the reader or a writer stays")
    row["sound"] = f"{seen['sound']:.4f}" if isinstance(seen.get("sound"), float) else seen.get("sound", "-")
    if played and not (isinstance(seen.get("sound"), float) and seen["sound"] > 0.001):
        faults.append("silent")
    row["faults"] = faults
    return row


environment = json.loads(Path(READY).read_text())["environment"]
with tempfile.TemporaryDirectory(prefix="r-", dir="/tmp") as runtime:
    env = {**os.environ, **environment, "XDG_RUNTIME_DIR": runtime}
    with (OUT / "sound.txt").open("w") as log:
        sound = subprocess.Popen(["pulseaudio", "-n", "--daemonize=no", "--exit-idle-time=-1", "-L", "module-native-protocol-unix",
                                  "-L", "module-null-sink sink_name=trial"], env=env, stdout=log, stderr=log)
    try:
        wait_for(lambda: subprocess.run(["pactl", "info"], env=env, capture_output=True).returncode == 0, "sound", 20)
        with window_manager(env, OUT):
            rows = {loop: play(loop, env) for loop in LOOPS}
    finally:
        terminate_processes(sound)

own = rows.get("own", {}).get("dropped, %")
for loop, row in rows.items():
    if own == 0 and row.get("dropped, %", 0) > 5:
        row["faults"].append("drops pictures where GTK's own loop drops none")
names = list(dict.fromkeys(name for row in rows.values() for name in row))
print(f"\n{OUT.name}, {CLIP}".ljust(36) + "".join(f"{loop if loop == 'own' else loop + ' ms':>24}" for loop in rows))
for name in names:
    if name not in ("faults", "why it broke"):
        print(name.ljust(35) + "".join(f"{str(row.get(name, '-')):>24}" for row in rows.values()))
for loop, row in rows.items():
    print(f"{loop}: {'; '.join(row['faults']) or 'no fault'}; broke: {row['why it broke']}")
