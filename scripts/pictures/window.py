"""The app's real window under Xvfb, for the picture scripts beside this file:
opened over a library, driven with xdotool, read with tesseract, saved as PNGs.
"""
from contextlib import contextmanager
import csv
import io
import subprocess
import time

from linux_smoke import run_command, terminate_processes, wait_for


@contextmanager
def window_manager(env, out):
    with (out / "wm.txt").open("w") as log:
        wm = subprocess.Popen(["xfwm4", "--compositor=on", "--sm-client-disable"], env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            wait_for(lambda: "_GTK_FRAME_EXTENTS" in run_command(env, "xprop", "-root", "_NET_SUPPORTED"), "wm", 40)
            yield
        finally:
            terminate_processes(wm, timeout=15)


@contextmanager
def open_window(root, env, library, out, size, *, log="app.txt", kind=None):
    """`root`'s debug build over `library`, or the one in `env`'s own home without it,
    as a Window (or `kind` of one); quit as a person quits it."""
    over = ["--data-dir", str(library)] if library else []
    with (out / log).open("w") as app_log:
        app = subprocess.Popen([str(root / "target/debug/agent-interface-desktop"), *over],
                               env=env, stdout=app_log, stderr=subprocess.STDOUT)
        try:
            found = wait_for(lambda: run_command(env, "xdotool", "search", "--onlyvisible", "--pid", str(app.pid), check=False),
                             "window", 60).splitlines()[0]
            window = (kind or Window)(env, app, found, out)
            window.command("xdotool", "windowactivate", "--sync", found)
            window.resize(*size)
            yield window
            window.command("xdotool", "key", "--clearmodifiers", "ctrl+shift+q")
            app.wait(timeout=15)
        finally:
            terminate_processes(app, timeout=15)


def plain(blur):
    """Dark words on a white ground, whatever the theme and the button under
    them: what differs from its surroundings. Tesseract misses whole rows
    without it."""
    return ("-colorspace", "Gray", "(", "+clone", "-blur", f"0x{blur}", ")", "-compose", "difference", "-composite",
            "-negate", "-level", "40%,95%")


# (blur, enlarged) in the order they are tried. The second reads a card's
# buttons and the shortest names, which the first misses; it misses others.
READINGS = ((20, 3), (8, 4))


class Window:
    """What a click or a picture cannot find is printed as "missing ..." and
    the script goes on, so one moved word costs one picture."""

    def __init__(self, env, app, id, out):
        self.env, self.app, self.id, self.out = env, app, id, out
        self.size = (0, 0)

    def command(self, *args, check=True):
        return run_command(self.env, *args, check=check)

    def grab(self, path):
        self.command("import", "-window", self.id, str(path))

    def words(self, min_x=0, max_x=None, min_y=0, max_y=None, *, reading=READINGS[0]):
        """The words of that part of the window, read from it alone and
        enlarged: over the whole window tesseract misses small text."""
        assert self.app.poll() is None, "application exited"
        blur, scale = reading
        w, h = (max_x or self.size[0]) - min_x, (max_y or self.size[1]) - min_y
        current, part = self.out / "current.png", self.out / "part.png"
        self.grab(current)
        self.command("convert", str(current), "-crop", f"{w}x{h}+{min_x}+{min_y}", "+repage",
                     *plain(blur), "-resize", f"{scale}00%", str(part))
        tsv = self.command("tesseract", str(part), "stdout", "--psm", "11", "tsv")
        found = [word for word in csv.DictReader(io.StringIO(tsv), delimiter="\t", quoting=csv.QUOTE_NONE) if (word.get("text") or "").strip()]
        for word in found:
            word.update({k: int(word[k]) // scale for k in ("left", "top", "width", "height")})
            word["left"] += min_x
            word["top"] += min_y
        return sorted(found, key=lambda word: (word["top"], word["left"]))

    @staticmethod
    def matches(found, word):
        text = found["text"].strip().lstrip("|")  # The caret, at the start of an empty field.
        # Every reading can lose a dot, and router.rs becomes routerrs.
        text, bare = text.replace(".", ""), word.replace(".", "")
        return text.rstrip(",:;?!·…|") == bare or (len(word) > 8 and bare in text)

    def find(self, word, *, last=False, **part):
        """The first of `word` in that part of the window, or the `last`. A
        reading can miss one of several: name the part that holds only yours."""
        for reading in READINGS:
            if found := [w for w in self.words(**part, reading=reading) if self.matches(w, word)]:
                return found[-1 if last else 0]
        return None

    def poll(self, check, seconds):
        """What `check` finds within `seconds`, or nothing."""
        try:
            return wait_for(check, "poll", seconds)
        except AssertionError:
            return None

    def click_at(self, x, y, *, button=1, settle=1.5):
        self.command("xdotool", "mousemove", "--window", self.id, str(x), str(y))
        self.command("xdotool", "click", str(button))
        time.sleep(settle)

    @staticmethod
    def middle(found):
        return found["left"] + found["width"] // 2, found["top"] + found["height"] // 2

    def click_on(self, found, **how):
        self.click_at(*self.middle(found), **how)

    def wait(self, word, *, tries=10, last=False, **part):
        """`word` once it shows, waiting `tries` seconds for it."""
        found = self.poll(lambda: self.find(word, last=last, **part), tries)
        if not found:
            print("missing", word)
        return found

    def click(self, word, *, button=1, settle=1.5, **how):
        """Click `word` once it shows, waiting for it as `wait` does."""
        found = self.wait(word, **how)
        if found:
            self.click_on(found, button=button, settle=settle)
        return found

    def hover_at(self, x, y):
        """Rest the pointer there, for a `shot` with `rest=False`."""
        self.command("xdotool", "mousemove", "--window", self.id, str(x), str(y))
        time.sleep(1)

    def hover(self, word, **how):
        """Rest the pointer on `word` once it shows, waiting for it as `wait` does."""
        found = self.wait(word, **how)
        if found:
            self.hover_at(*self.middle(found))
        return found

    def key(self, *keys, settle=1.5):
        self.command("xdotool", "key", "--clearmodifiers", *keys)
        time.sleep(settle)

    def scroll(self, x, y, *, up=False, times=8):
        self.command("xdotool", "mousemove", "--window", self.id, str(x), str(y))
        self.command("xdotool", "click", "--repeat", str(times), "--delay", "60", "4" if up else "5")
        time.sleep(1.5)

    def resize(self, width, height):
        self.size = (width, height)
        self.command("xdotool", "windowsize", "--sync", self.id, str(width), str(height))
        time.sleep(3)

    def still(self, limit=150):
        """Wait until two pictures a second apart are the same: a debug build
        on a busy machine draws long after a key, however idle it looks."""
        before, now = self.out / "before.png", self.out / "now.png"
        self.grab(before)
        end = time.monotonic() + limit
        while time.monotonic() < end:
            time.sleep(1)
            self.grab(now)
            # The caret blinks: a few points may differ.
            compared = subprocess.run(["compare", "-metric", "AE", str(before), str(now), "null:"],
                                      env=self.env, text=True, capture_output=True, timeout=60)
            if compared.returncode < 2 and float(compared.stderr.split()[0]) < 200:
                break
            now.replace(before)
        else:
            print("missing a still window")
        before.unlink(missing_ok=True)
        now.unlink(missing_ok=True)

    def shot(self, name, *, rest=True):
        """Save the window as `name`.png, the pointer out of the way first
        unless what it is over is the picture (`rest=False`)."""
        if rest:
            time.sleep(1.2)
            self.command("xdotool", "mousemove", "--window", self.id, "5", "5")
            time.sleep(0.5)
        path = self.out / f"{name}.png"
        path.parent.mkdir(parents=True, exist_ok=True)
        self.grab(path)
        print("shot", name)
