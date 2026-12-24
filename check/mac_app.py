"""A published video's card in a Document, in the packaged app over the stand-in on macOS, driven
by keys and the mouse. Nobody looks at it here: the pictures and the request log tell what happened."""
import ctypes
import re
import subprocess
import sys
import time

from steps import OUT, ROOT, StandIn, asked, finish, step, until

# Where things stood in the pictures of run 51594078379, whose screen is 1024 by 768 points.
PANE = (277, 80, 1000, 661)  # The page, under its bar: left, top, right, bottom.
BACK, CHAT = (299, 56), (971, 56)
OWN, MIDDLE = (638, 371), (646, 370)  # The page's own video; one that has the pane.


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
CODES = dict(down=125, enter=36, escape=53, page_down=121, one=18, two=19, n=45, q=12)


def key(name, *modifiers):
    held = f" using {{{', '.join(f'{each} down' for each in modifiers)}}}" if modifiers else ""
    events(f"key code {CODES[name]}{held}")


def shot(name):
    path = OUT / f"{name}.png"
    done = run("screencapture", "-x", str(path))
    assert path.exists(), f"no picture: {done.stderr.strip()}"
    return path


def alike(one, other):
    """How alike the page is in two pictures: 1 for the same."""
    left, top, right, bottom = PANE
    part = f"crop={right - left}:{bottom - top}:{left}:{top}"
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


graphics = ctypes.CDLL("/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices")


class Point(ctypes.Structure):
    _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]


graphics.CGEventCreateMouseEvent.restype = graphics.CGEventCreateScrollWheelEvent2.restype = ctypes.c_void_p
graphics.CGEventCreateMouseEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint32, Point, ctypes.c_uint32]
graphics.CGEventCreateScrollWheelEvent2.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_uint32, *[ctypes.c_int32] * 3]
graphics.CGEventPost.argtypes = [ctypes.c_uint32, ctypes.c_void_p]


def mouse(x, y, *kinds):
    """5 moves it there, 1 presses it, 2 lets it go."""
    for kind in kinds:
        graphics.CGEventPost(0, graphics.CGEventCreateMouseEvent(None, kind, Point(x, y), 0))
        time.sleep(0.1)


def click(x, y):
    mouse(x, y, 5, 1, 2)


def wheel(by):
    """Turn it over the page by so many points; below 0 the page goes on."""
    mouse(PANE[0] + 30, PANE[3] - 40, 5)
    graphics.CGEventPost(0, graphics.CGEventCreateScrollWheelEvent2(None, 0, 1, by, 0, 0))
    time.sleep(0.8)


def files(method="GET"):
    return [line for line in asked("/file") if f" {method} " in line]


def bar(path):
    """The right and bottom edge and the height of the last cyan bar in the page, or None. The
    clip's test pictures end in one on the right, and nothing else in this Document is cyan."""
    size = run("ffprobe", "-v", "error", "-show_entries", "stream=width,height", "-of", "csv=p=0", str(path)).stdout
    wide = int(size.split(",")[0])
    raw = run("ffmpeg", "-nostdin", "-v", "error", "-i", str(path), "-f", "rawvideo", "-pix_fmt", "rgb24", "-", text=False).stdout
    left, top, right, bottom = PANE
    rows = {}
    for y in range(top, bottom):
        found = [x for x in range(left, right)
                 if raw[(at := (y * wide + x) * 3)] < 90 and raw[at + 1] > 200 and raw[at + 2] > 200]
        if len(found) >= 25:
            rows[y] = max(found)
    if not rows:
        return None
    first = last = max(rows)
    while near := [y for y in range(first - 8, first) if y in rows]:
        first = near[0]
    return max(rows[y] for y in range(first, last + 1) if y in rows), last, last - first + 1


def card(name):
    """Scroll on until the whole card is there; where its still ends."""
    for go in [wheel] * 12 + [key] * 4:
        found = bar(shot(name))
        # Under the still are 47 points with the title and the button.
        if found and found[1] + 47 < PANE[3]:
            print(f"the card's still ends at {found[:2]}, {found[2]} high")
            return found
        if go is wheel:
            wheel(-160)
        else:
            click(PANE[0] + 30, PANE[3] - 40)
            key("page_down")
            time.sleep(0.8)
    raise AssertionError("no card in the page")


def press_open(still):
    """Press Open by the measures of theme.css: 62 by 31 points, 10 from the right, 8 under the still."""
    count, ranges = len(files("HEAD")), len(files())
    click(still[0] - 41, still[1] + 24)
    until(lambda: len(files("HEAD")) > count, 15, "HEAD of the file: Open was not hit, or did nothing")
    until(lambda: len(files()) > ranges, 15, "a first range")
    time.sleep(3)


def same_place(name, before, still, least=0.98):
    """The Document is there again, at the place it had."""
    time.sleep(1)
    after = shot(name)
    same, now = alike(before, after), bar(after)
    print(f"alike, {name}: {same:.4f}; the still ends at {now and now[:2]}")
    assert now == still and same > least, "not the same place"


def quiet():
    """No range is asked for any more."""
    time.sleep(1.5)
    count = len(files())
    time.sleep(3)
    assert len(files()) == count, "ranges go on"


still = before = None
stand = StandIn("/usr/bin/python3", sys.argv[1], "--clips", str(ROOT / "clips"), "--seconds", "20", "--app-log")
stand.start(420)
with step("the app is there and takes keys"):
    until(lambda: len([line for line in asked("/still") if " 200 " in line]) == 3, 90, "three stills")
    events("set frontmost of APP to true")
    print("windows:", events("get {position, size} of windows of APP"))
with step("the Document opens"):
    key("two", "command")
    time.sleep(1)
    key("down")
    key("enter")
    until(lambda: asked("GET /api/documents/50"), 15, "the Document")
    time.sleep(3)
    shot("01-document")
with step("the page's own video plays, and is paused after its tab was left"):
    click(*OWN)
    time.sleep(1)
    plays("02-own-video")
    key("one", "command")
    time.sleep(2)
    shot("03-other-tab")
    key("two", "command")
    time.sleep(1)
    plays("04-own-video-back", False)
with step("the card in the page"):
    still = card("05-card")
    before = OUT / "05-card.png"
with step("Open shows the video, paused, before it ever played"):
    press_open(still)
    plays("06-opened", False)
    print("its first picture:", "is there" if bar(OUT / "06-opened.png") else "is NOT there")
with step("it plays"):
    click(*MIDDLE)
    time.sleep(1)
    plays("07-plays")
with step("Back in the bar goes to the same place, and the ranges stop"):
    click(*BACK)
    same_place("08-after-back", before, still)
    quiet()
with step("so does Escape"):
    press_open(still)
    shot("09-opened-again")
    key("escape")
    same_place("10-after-escape", before, still)
with step("the next Escape closes the Document"):
    key("escape")
    time.sleep(1.5)
    assert not bar(shot("11-documents")), "the Document is still there"
with step("Open works while the keys are in the Chat beside the page"):
    count = len(asked("GET /api/documents/50"))
    key("enter")
    try:
        until(lambda: len(asked("GET /api/documents/50")) > count, 4, "the Document again")
    except AssertionError:
        key("down")
        key("enter")
        until(lambda: len(asked("GET /api/documents/50")) > count, 15, "the Document again")
    time.sleep(3)
    click(*CHAT)
    time.sleep(1)
    # They show in the pictures whose keys they are.
    for _ in range(4):
        key("n")
    still = card("12-written-in-the-chat")
    before = OUT / "12-written-in-the-chat.png"
    press_open(still)
    shot("13-opened-beside-the-chat")
    key("escape")
    # The Chat's field has lost the keys meanwhile, which shows.
    same_place("14-after-escape", before, still, 0.9)
    key("escape")
    time.sleep(1.5)
    assert not bar(shot("15-documents-again")), "the Document is still there"
with step("quit, and nothing is left"):
    key("q", "command")
    stand.end()
if stand.child.poll() is None:
    stand.child.terminate()
    stand.child.wait(60)
finish()
