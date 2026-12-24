"""The app over the stand-in under Xvfb, at the left of a wide screen, for the checks beside this file."""
from contextlib import contextmanager
import os
import sys

from steps import OUT, ROOT, WORDS, StandIn, asked, step, until

sys.path[:0] = [str(ROOT / "scripts"), str(ROOT / "scripts/pictures")]
from linux_smoke import run_command
from window import Window, window_manager

env = dict(os.environ)
CARD, LONG, TABLE = ("Harbour", 50), ("Meadow", 49), ("Orchard", 48)


@contextmanager
def app():
    with window_manager(env, OUT):
        stand = StandIn(sys.executable, ROOT / "target/debug/agent-interface-desktop",
                        "--clips", str(ROOT / "clips"), "--seconds", "5")
        try:
            stand.start(180)
            found = until(lambda: run_command(env, "xdotool", "search", "--onlyvisible", "--pid", str(stand.app), check=False),
                          60, "a window").splitlines()[0]
            window = Window(env, stand, found, OUT)
            window.command("xdotool", "windowactivate", "--sync", found)
            window.resize(1400, 860)
            window.command("xdotool", "windowmove", found, "0", "0")
            until(lambda: len([line for line in asked("/still") if " 200 " in line]) == 3, 60, "three stills")
            window.key("alt+2")
            until(lambda: asked("GET /api/documents?"), 20, "the list of Documents")
            window.still(20)
            yield window
            with step("quit, and nothing is left"):
                window.command("xdotool", "windowactivate", "--sync", window.id)
                window.command("xdotool", "key", "--clearmodifiers", "ctrl+shift+q")
                stand.end()
        finally:
            if stand.child.poll() is None:
                stand.child.terminate()
                stand.child.wait(60)


def open_document(window, document, last=None):
    """Open it from the list, and wait for its page, or for `last`, a word in it."""
    word, id = document
    count = len(asked(f"GET /api/documents/{id} "))
    assert window.click(word, tries=15, min_x=540), f"no {word} in the list"
    until(lambda: len(asked(f"GET /api/documents/{id} ")) > count, 20, f"the Document {id}")
    if last:
        assert window.wait(last, tries=20, min_x=280, min_y=100), f"no {last} in the page"


def told():
    """What the app itself said so far, for this check alone."""
    return [line for line in WORDS.read_text(errors="replace").splitlines() if line.startswith("check: ")]
