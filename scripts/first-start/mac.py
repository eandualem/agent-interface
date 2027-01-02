"""The installed app on a Mac's own screen, for walk.py: read with the system's text recognition
and pressed with its mouse events, and the Mac as a new one has it, without Git and Apple's tools."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import signal
import subprocess
import time

HERE = Path(__file__).resolve().parent
LOOK = Path.home() / "first-start-look"
APP = Path.home() / "Applications/Agent Interface.app"
LOGS = Path.home() / "Library/Logs/Agent Interface"
TOOLS = Path("/Library/Developer/CommandLineTools")
# What brings a Git here: Homebrew on either kind of Mac, Apple's tools, and every Xcode.
BRINGS_GIT = [*map(Path, ("/opt/homebrew", "/usr/local/Homebrew", "/usr/local/Cellar")), TOOLS, *Path("/Applications").glob("Xcode*.app")]
BROWSERS = ("Safari", "Google Chrome", "Firefox", "Microsoft Edge")
# Whose window Apple's is that installs its tools, and the buttons of it that lead on.
APPLES, ON = "Install Command Line", r"^(Install|Agree|Done|OK)$"


def bare(run):
    """Take Git, Homebrew and Apple's tools away. From here on /usr/bin/git only stands for Apple's:
    nothing of the walk may run it, as that opens Apple's window by itself."""
    if code := run(f"swiftc -O '{HERE / 'mac.swift'}' -o '{LOOK}'"):
        return code
    for there in BRINGS_GIT:
        # Links to an Xcode stand beside it: the one that is no longer there leads nowhere.
        if os.path.lexists(there) and (code := run(f"sudo mv '{there}' '{there}.away'")):
            return code
    if code := run("sudo xcode-select --reset; ls -la /Applications /Library/Developer"):
        return code
    return run("for each in git tmux brew claude codex; do which -a $each; done; "
               "test -z \"$(PATH=$PATH:/usr/local/bin:/opt/homebrew/bin which -a git tmux brew | grep -vx /usr/bin/git)\"")


def asked(*words):
    return subprocess.run([str(LOOK), *map(str, words)], check=True, capture_output=True, text=True, timeout=90).stdout


def apples_window():
    return any(window["owner"].startswith(APPLES) for window in json.loads(asked("windows")))


class Screen:
    def __init__(self, env, out):
        self.env, self.out = env, out
        self.front, self.windows = None, []

    def look(self, path):
        """Keep the screen as `path`; the lines of the program in front, from the top, with their places."""
        for _ in range(10):
            subprocess.run(["screencapture", "-x", str(path)], check=True, timeout=30)
            seen = json.loads(asked("look", path))
            browsers = [window for window in seen["windows"] if window["owner"] in BROWSERS]
            if not browsers:
                break
            # A sign-in's page shows its address: it is noted by the browser alone and goes, and so does the picture.
            path.unlink()
            with (self.out / "opened-pages.txt").open("a") as kept:
                kept.write(f"{time.strftime('%H:%M:%S', time.gmtime())} {browsers[0]['owner']}\n")
            for pid in {window["pid"] for window in browsers}:
                os.kill(pid, signal.SIGKILL)
            time.sleep(1)
            subprocess.run(["open", str(APP)], env=self.env, check=True, timeout=60)
            time.sleep(1)
        else:
            raise RuntimeError("a browser's window comes again and again")
        self.windows = seen["windows"]
        self.front = self.windows[0]["owner"] if self.windows else None
        return sorted(seen["lines"], key=lambda line: (line["y"], line["x"]))

    def clipboard(self, text=None):
        """What the clipboard holds, or make it hold `text`."""
        if text is None:
            return subprocess.run(["pbpaste"], env=self.env, text=True, capture_output=True, timeout=10).stdout
        subprocess.run(["pbcopy"], env=self.env, input=text, text=True, check=True, timeout=10)

    def click(self, x, y):
        asked("click", x, y)


@contextmanager
def opened(env, out):
    if apples_window():
        raise RuntimeError("Apple's window for its tools came before the app was opened")
    subprocess.run(["open", str(APP)], env=env, check=True, timeout=120)
    try:
        yield Screen(env, out.with_name(out.name.removesuffix("-scratch")))
    finally:
        # The app itself goes with the machine.
        (out / "app.txt").write_text("".join(f"== {log.name}\n{log.read_text(errors='replace')}" for log in sorted(LOGS.glob("*")) if log.is_file()))
