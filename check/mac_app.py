"""The packaged app over the stand-in on macOS, driven by keys and the mouse. Nobody looks at
it here: the pictures, the request log and the memory table tell what happened."""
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


def run(*command, seconds=30, **how):
    return subprocess.run(command, **{"text": True, "capture_output": True, "timeout": seconds, **how})


def events(line):
    """One line for System Events; APP in it is the app."""
    line = line.replace("APP", f"(first process whose unix id is {stand.app})")
    done = run("osascript", "-e", f'tell application "System Events" to {line}')
    if done.returncode:
        raise AssertionError(f"System Events: {done.stderr.strip()}")
    return done.stdout.strip()


# Key codes, whatever the keyboard's layout.
CODES = dict(right=124, left=123, down=125, enter=36, escape=53, one=18, two=19, k=40, n=45, q=12)


def key(name, *modifiers):
    held = f" using {{{', '.join(f'{each} down' for each in modifiers)}}}" if modifiers else ""
    events(f"key code {CODES[name]}{held}")


def shot(name):
    path = OUT / f"{name}.png"
    done = run("screencapture", "-x", str(path))
    assert path.exists(), f"no picture: {done.stderr.strip()}"
    return path


SIDE = "crop=160:300:20:200"  # The app's own panel, left of every pane.


def alike(one, other, part="null"):
    """How alike two pictures, or a part of them, are: 1 for the same."""
    told = run("ffmpeg", "-nostdin", "-hide_banner", "-i", str(one), "-i", str(other), "-lavfi",
               f"[0]{part}[a];[1]{part}[b];[a][b]ssim", "-f", "null", "-")
    return float(re.search(r"All:([\d.]+)", told.stderr)[1])


def plays(name, wanted=True):
    """Whether two pictures some time apart differ, as they do while a clip plays."""
    one = shot(name)
    time.sleep(2)
    same = alike(one, shot(f"{name}-later"))
    print(f"alike, {name}: {same:.4f}")
    assert same < 0.99 if wanted else same > 0.995, "it stands still" if wanted else "it plays on"


def panel(before, name, wanted):
    """Wait up to 6 s until the app's own panel is there as it was `before`, or is gone."""
    begun = time.monotonic()
    while True:
        side = alike(before, shot(name), SIDE)
        took = time.monotonic() - begun
        reached = side > 0.95 if wanted else side < 0.9
        if reached or took > 6:
            print(f"{name}, {took:.1f} s: the panel is alike {side:.4f}")
            return reached
        time.sleep(0.5)


def mouse(x, y, *kinds):
    """5 moves it there, 1 presses it, 2 lets it go."""
    class Point(ctypes.Structure):
        _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]
    graphics = ctypes.CDLL("/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices")
    graphics.CGEventCreateMouseEvent.restype = ctypes.c_void_p
    graphics.CGEventCreateMouseEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint32, Point, ctypes.c_uint32]
    graphics.CGEventPost.argtypes = [ctypes.c_uint32, ctypes.c_void_p]
    for kind in kinds:
        graphics.CGEventPost(0, graphics.CGEventCreateMouseEvent(None, kind, Point(x, y), 0))
        time.sleep(0.1)


def click(x, y):
    mouse(x, y, 5, 1, 2)


def middle():
    """A place in the picture of a video, whose pane fills the window right of the panel."""
    x, y, wide, high = [int(number) for number in re.findall(r"-?\d+", events("get {position, size} of window 1 of APP"))]
    return x + wide * 0.6, y + high * 0.45


def hover():
    """Move the mouse over the video, so that its controls show."""
    x, y = middle()
    mouse(x, y, 5)
    time.sleep(0.2)
    mouse(x + 20, y + 5, 5)
    time.sleep(0.4)


def files(method="GET", of=""):
    return [line for line in asked("/file") if f" {method} " in line and of in line]


def opened(before, seconds=15):
    """Wait for one more HEAD than `before` and a range after it; the file's path."""
    until(lambda: len(files("HEAD")) > before, seconds, "HEAD of the file")
    path = files("HEAD")[-1].split()[2]
    until(lambda: files()[-1:] > files("HEAD")[-1:], seconds, "a first range")
    return path


def card(place):
    """Open the card at `place` of the list, wherever its ring is."""
    count = len(files("HEAD"))
    for name in ["left"] * 3 + ["right"] * place + ["enter"]:
        key(name)
    return opened(count)


def quiet(what, of=""):
    """No range is asked for any more."""
    time.sleep(1.5)
    count = len(files(of=of))
    time.sleep(3)
    assert len(files(of=of)) == count, f"ranges go on: {what}"


def pages():
    """How many page processes are the app's, by the stand-in's last memory line."""
    return (asked("memory ") or [""])[-1].count("WebContent")


def webkit():
    """The last memory line of the stand-in, and the processes of pages, whoever's they are."""
    ages = [" ".join(line.split()[:2]) for line in run("ps", "-axo", "pid=,etime=,args=").stdout.splitlines()
            if "com.apple.WebKit.WebContent" in line]
    return f"{(asked('memory ') or ['no memory line'])[-1]}; page processes and their age: {ages or 'none'}"


def pink(path):
    """The middle of what is as pink as the link to the end of the long page."""
    size = run("ffprobe", "-v", "error", "-show_entries", "stream=width,height", "-of", "csv=p=0", str(path)).stdout
    wide = int(size.split(",")[0])
    raw = run("ffmpeg", "-nostdin", "-v", "error", "-i", str(path), "-f", "rawvideo", "-pix_fmt", "rgb24", "-", text=False).stdout
    found = [divmod(at // 3, wide) for at in range(0, len(raw), 3) if raw[at] > 200 and raw[at + 1] < 90 and raw[at + 2] > 200]
    assert found, "no such link in the picture"
    return sum(x for _, x in found) / len(found), sum(y for y, _ in found) / len(found)


stand = StandIn("/usr/bin/python3", APP, "--clips", str(ROOT / "clips"), "--app-log")
stand.start(420)
with step("the list, with three stills"):
    until(lambda: len([line for line in asked("/still") if " 200 " in line]) == 3, 90, "three stills")
    time.sleep(1)
    shot("01-list")
with step("the app is in front and takes keys"):
    events("set frontmost of APP to true")
    print("windows:", events("get {position, size} of windows of APP"))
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
    plays("03-after-1s")
    time.sleep(5)
    print(f"{len(files())} ranges so far; {webkit()}")
    print(run("footprint", "-p", str(stand.app)).stdout.split("\n\n")[0][:600])
with step("a click pauses it, a second one lets it go on"):
    click(*middle())
    time.sleep(1)
    plays("04-clicked", False)
    click(*middle())
    time.sleep(1)
    plays("05-clicked-again")
with step("Escape goes back to the list and the ranges stop"):
    key("escape")
    time.sleep(1.5)
    shot("06-after-escape")
    quiet("after Escape")
    # The stand-in's table wants a minute of rest after closing; should the page's process be
    # kept, these lines take the table's place.
    print("6 s after closing:", webkit())
    time.sleep(6)
    print("12 s after closing:", webkit())
    time.sleep(50)
    print("62 s after closing:", webkit())
with step("another tab pauses it"):
    card(0)
    time.sleep(3)
    shot("07-before-the-tab")
    key("two", "command")
    time.sleep(2)
    shot("08-other-tab")
    key("one", "command")
    time.sleep(1)
    plays("09-back", False)
    key("escape")
    time.sleep(1.5)
with step("full screen, and Escape back into the pane, where it still plays"):
    card(1)
    time.sleep(2)
    before = shot("10-longer-one")
    # The button's place in run 1, and those beside it. Elsewhere a click pauses, a second one undoes that.
    for place in (306, 275, 337):
        hover()
        shot("11-controls")
        print("a click at", place)
        click(place, 101)
        if panel(before, "12-full-screen", False):
            time.sleep(1)
            shot("12-full-screen")
            break
        click(*middle())
        time.sleep(1)
    else:
        raise AssertionError("it did not fill the screen")
    key("escape")
    assert panel(before, "13-after-escape", True), "it is not back in the pane"
    plays("13-back-in-the-pane")
with step("the next Escape goes back to the list"):
    key("escape")
    time.sleep(1.5)
    shot("14-list-after-full-screen")
    quiet("after full screen")
with step("minimised while it plays, it is paused on coming back"):
    card(1)
    time.sleep(3)
    shot("15-before-minimising")
    events('set value of attribute "AXMinimized" of window 1 of APP to true')
    time.sleep(4)
    events('set value of attribute "AXMinimized" of window 1 of APP to false')
    events("set frontmost of APP to true")
    time.sleep(1.5)
    plays("16-back-from-the-dock", False)
with step("the Jump palette over it while it plays"):
    click(*middle())
    time.sleep(1)
    key("k", "command")
    time.sleep(1)
    shot("17-jump-over-the-video")
    key("escape")
    time.sleep(1)
    shot("18-jump-closed")
    key("escape")
    time.sleep(1.5)
    shot("19-list-again")
first = None
with step("the 4K video opens and plays"):
    first = card(2)
    time.sleep(3)
    plays("20-4k")
    print(webkit())
with step("a video in a second window ends the first one"):
    key("n", "command")
    until(lambda: events("count windows of APP") == "2", 15, "a second window")
    time.sleep(3)
    shot("21-second-window")
    second = card(0)
    assert first and second != first, "the same video"
    quiet("in the first window", of=first)
    plays("22-plays-in-the-second")
    until(lambda: pages() == 1, 25, "one page process alone")
    print(webkit())
with step("closing that window ends its video"):
    events('click (first button of window 1 of APP whose subrole is "AXCloseButton")')
    until(lambda: events("count windows of APP") == "1", 10, "one window")
    quiet("after closing its window")
    until(lambda: pages() == 0, 25, "no page process")
    shot("23-first-window")
with step("the Document with a video in it"):
    key("two", "command")
    time.sleep(1)
    key("down")
    key("enter")
    until(lambda: asked("GET /api/documents/50"), 15, "the Document")
    time.sleep(3)
    hover()
    shot("24-document")
with step("the long Document, and a link inside it"):
    key("escape")
    time.sleep(1.5)
    shot("25-documents")
    key("down")
    key("enter")
    until(lambda: asked("GET /api/documents/49"), 15, "the long Document")
    time.sleep(2)
    top = shot("26-long-page")
    click(*pink(top))
    time.sleep(1.5)
    same = alike(top, shot("27-its-end"))
    print(f"alike after the link: {same:.4f}")
    assert same < 0.95, "the page did not move"
with step("a video is open again"):
    key("one", "command")
    time.sleep(1)
    card(0)
    time.sleep(2)
    shot("28-before-quitting")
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
