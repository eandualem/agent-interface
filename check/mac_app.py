"""The packaged app over the stand-in on macOS, driven by the keyboard. Nobody looks at it
here: the pictures, the request log and the memory table tell what happened."""
import ctypes
from pathlib import Path
import re
import subprocess
import sys
import time

from steps import OUT, ROOT, StandIn, asked, finish, step, until

APP = sys.argv[1]
begun = OUT / "begun"
begun.touch()


def run(*command, seconds=30):
    return subprocess.run(command, text=True, capture_output=True, timeout=seconds)


def events(line):
    """One line for System Events."""
    done = run("osascript", "-e", f'tell application "System Events" to {line}')
    if done.returncode:
        raise AssertionError(f"System Events: {done.stderr.strip()}")
    return done.stdout.strip()


# Key codes, whatever the keyboard's layout.
CODES = dict(right=124, left=123, enter=36, escape=53, space=49, home=115, end=119, one=18, two=19, q=12)


def key(name, *modifiers):
    held = f" using {{{', '.join(f'{each} down' for each in modifiers)}}}" if modifiers else ""
    events(f"key code {CODES[name]}{held}")


def shot(name):
    path = OUT / f"{name}.png"
    done = run("screencapture", "-x", str(path))
    assert path.exists(), f"no picture: {done.stderr.strip()}"
    return path


def alike(one, other):
    """How alike two pictures are, 1 for the same."""
    told = run("ffmpeg", "-nostdin", "-hide_banner", "-i", str(one), "-i", str(other), "-lavfi", "ssim", "-f", "null", "-")
    return float(re.search(r"All:([\d.]+)", told.stderr)[1])


def click(x, y):
    class Point(ctypes.Structure):
        _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]
    graphics = ctypes.CDLL("/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices")
    graphics.CGEventCreateMouseEvent.restype = ctypes.c_void_p
    graphics.CGEventCreateMouseEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint32, Point, ctypes.c_uint32]
    graphics.CGEventPost.argtypes = [ctypes.c_uint32, ctypes.c_void_p]
    for kind in (5, 1, 2):  # moved, left down, left up
        graphics.CGEventPost(0, graphics.CGEventCreateMouseEvent(None, kind, Point(x, y), 0))
        time.sleep(0.1)


def files(method="GET"):
    return [line for line in asked("/file") if f" {method} " in line]


def opened(before, seconds=15):
    """Wait for one more HEAD than `before` and a range after it."""
    until(lambda: len(files("HEAD")) > before, seconds, "HEAD of the file")
    ranges = len(files())
    until(lambda: len(files()) > ranges or files()[-1:] > files("HEAD")[-1:], seconds, "a first range")


def webkit():
    """The last memory line of the stand-in, and the processes of pages, whoever's they are."""
    pages = [" ".join(line.split()[:2]) for line in run("ps", "-axo", "pid=,etime=,args=").stdout.splitlines()
             if "com.apple.WebKit.WebContent" in line]
    return f"{(asked('memory ') or ['no memory line'])[-1]}; page processes and their age: {pages or 'none'}"


stand = StandIn("/usr/bin/python3", APP, "--clips", str(ROOT / "clips"), "--app-log")
stand.start(420)
with step("the list, with three stills"):
    until(lambda: len([line for line in asked("/still") if " 200 " in line]) == 3, 90, "three stills")
    time.sleep(1)
    shot("01-list")
with step("the app is in front and takes keys"):
    events(f"set frontmost of (first process whose unix id is {stand.app}) to true")
    print("windows:", events(f"get {{position, size}} of windows of (first process whose unix id is {stand.app})"))
    until(lambda: len(asked("memory ")) >= 1, 15, "a memory line")
    print("before a video:", webkit())
with step("the arrow and Enter open the first video"):
    key("right")
    time.sleep(0.3)
    shot("02-ring")
    key("enter")
    opened(0)
with step("it plays"):
    time.sleep(1)
    one = shot("03-after-1s")
    time.sleep(2)
    three = shot("04-after-3s")
    time.sleep(7)
    ten = shot("05-after-10s")
    print(f"alike: 1 s and 3 s {alike(one, three):.4f}, 3 s and 10 s {alike(three, ten):.4f}")
    print(f"{len(files())} ranges so far; {webkit()}")
    print(run("footprint", "-p", str(stand.app)).stdout.split("\n\n")[0][:600])
    assert alike(one, three) < 0.99 and alike(three, ten) < 0.99, "the picture stands still"
with step("a click pauses it, a second one lets it go on"):
    x, y, wide, high = [int(number) for number in re.findall(r"-?\d+", events(
        f"get {{position, size}} of window 1 of (first process whose unix id is {stand.app})"))]
    click(x + wide * 0.6, y + high * 0.45)
    time.sleep(1)
    one = shot("06-clicked")
    time.sleep(1.5)
    other = shot("07-clicked-later")
    print(f"alike after a click: {alike(one, other):.4f}")
with step("space"):
    key("space")
    time.sleep(1)
    one = shot("08-space")
    time.sleep(1.5)
    print(f"alike after space: {alike(one, shot('09-space-later')):.4f}")
with step("the End and Home keys seek far"):
    for name in ("end", "home"):
        count = len(files())
        key(name)
        time.sleep(2.5)
        shot(f"10-{name}")
        print(f"after {name}:", *files()[count:][:6] or ["no new range"], sep="\n    ")
with step("Escape goes back to the list and the ranges stop"):
    key("escape")
    time.sleep(1.5)
    shot("11-after-escape")
    count = len(files())
    time.sleep(3)
    assert len(files()) == count, "ranges go on"
    # Closed 5 s ago. The stand-in's table wants a minute of rest after it; should the page's
    # process be kept, these lines take the table's place.
    print("5 s after closing:", webkit())
    time.sleep(6)
    print("11 s after closing:", webkit())
    time.sleep(50)
    print("61 s after closing:", webkit())
    shot("12-a-minute-later")
with step("another tab pauses it"):
    count = len(files("HEAD"))
    key("enter")
    opened(count)
    time.sleep(3)
    shot("13-before-the-tab")
    key("two", "command")
    time.sleep(2)
    shot("14-other-tab")
    key("one", "command")
    time.sleep(1)
    one = shot("15-back")
    time.sleep(2)
    same = alike(one, shot("16-back-later"))
    print(f"alike after coming back: {same:.4f}")
    assert same > 0.995, "it plays on"
with step("the 4K video opens and plays"):
    key("escape")
    time.sleep(1.5)
    shot("17-list-again")
    count = len(files("HEAD"))
    key("right")
    key("right")
    key("enter")
    opened(count)
    time.sleep(3)
    one = shot("18-4k")
    time.sleep(3)
    print(f"alike: {alike(one, shot('19-4k-later')):.4f}; {webkit()}")
with step("the Document with a video in it"):
    key("two", "command")
    time.sleep(1)
    key("right")
    key("enter")
    until(lambda: asked("GET /api/documents/50"), 15, "the Document")
    time.sleep(3)
    shot("20-document")
with step("quit with the video open, and nothing is left"):
    key("q", "command")
    stand.end()
if stand.child.poll() is None:
    stand.child.terminate()
    stand.child.wait(60)
with step("nothing of the copy is left in the account's Library"):
    caches = [run("getconf", f"DARWIN_USER_{name}_DIR").stdout.strip() for name in ("CACHE", "TEMP")]
    places = [str(Path.home() / "Library"), *caches]
    named = run("find", *places, "-name", "*videocheck*", seconds=120).stdout.split("\n")[:-1]
    print("bears its name:", *named or ["nothing"], sep="\n    ")
    newer = run("find", *places, "-newer", str(begun), "(", "-iname", "*agent-interface*", "-o", "-iname", "*agent interface*",
                "-o", "-iname", "*webkit*", ")", seconds=120).stdout.split("\n")[:-1]
    print("newer than the start, of the app or WebKit:", *newer[:60] or ["nothing"], sep="\n    ")
    crashes = [path.name for path in (Path.home() / "Library/Logs/DiagnosticReports").glob("*") if path.stat().st_mtime > begun.stat().st_mtime]
    print("crash reports:", *crashes or ["none"])
    assert not named, "something bears its name"
finish()
