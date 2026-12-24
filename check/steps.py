"""What both checks share: the stand-in as a child, its log, and steps that fail alone."""
from contextlib import contextmanager
import os
from pathlib import Path
import re
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / os.environ.get("CHECK_OUT", "check-out")
OUT.mkdir(parents=True, exist_ok=True)
LOG, RESULT, WORDS = OUT / "requests.txt", OUT / "result.txt", OUT / "stand-in.txt"
failed = []


def until(check, seconds, label):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if found := check():
            return found
        time.sleep(0.1)
    raise AssertionError(f"not within {seconds} s: {label}")


@contextmanager
def step(name):
    """One that fails is told, and the rest goes on."""
    begun = time.monotonic()
    try:
        yield
    except Exception as error:
        failed.append(name)
        print(f"FAILED  {name}: {error or type(error).__name__}", flush=True)
    else:
        print(f"ok      {name} ({time.monotonic() - begun:.1f} s)", flush=True)


def asked(what=""):
    """The lines of the request log so far that hold `what`."""
    return [line for line in (LOG.read_text().splitlines() if LOG.exists() else []) if what in line]


class StandIn:
    def __init__(self, python, app, *options, **how):
        with WORDS.open("w") as words:
            self.child = subprocess.Popen(
                [python, "-u", "-B", str(ROOT / "scripts/video-stand-in.py"), str(app), "--log", str(LOG),
                 "--result", str(RESULT), *options], stderr=words, stdout=words, cwd=OUT, **how)

    def told(self, pattern, seconds):
        def look():
            if self.child.poll() is not None:
                raise AssertionError(f"the stand-in ended: {WORDS.read_text()}")
            return re.search(pattern, WORDS.read_text())
        return until(look, seconds, pattern)[1]

    def start(self, seconds):
        self.app = int(self.told(r"The app runs as (\d+)", seconds))
        self.folder = self.told(r"Everything is in (\S+)\. ", 1)

    def poll(self):
        """As a Popen of the app."""
        try:
            os.kill(self.app, 0)
        except ProcessLookupError:
            return 0

    def end(self):
        """Wait for its end, or end it, and say what is left of it."""
        try:
            self.child.wait(60)
        except subprocess.TimeoutExpired:
            self.child.terminate()
            self.child.wait(60)
            raise AssertionError("it had to be ended")
        finally:
            left = [line for line in subprocess.check_output(["ps", "-axo", "pid=,args="], text=True).splitlines()
                    if self.folder in line]
            print("processes left:", left or "none")
            print("folder left:", Path(self.folder).exists())
        assert self.child.returncode == 0, f"it ended with {self.child.returncode}"
        assert not left and not Path(self.folder).exists(), "something is left"


def finish():
    print(f"\n--- the stand-in said\n{WORDS.read_text()}")
    print("--- its result\n" + (RESULT.read_text() if RESULT.exists() else "NONE"))
    sys.exit(f"FAILED: {', '.join(failed)}" if failed else 0)
