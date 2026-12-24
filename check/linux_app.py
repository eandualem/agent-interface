"""The app over the stand-in under Xvfb: the list, the words of a card, the Document and
whether the video in it plays. With `document` as argument, the Document alone."""
import os
import subprocess
import sys
import time

from steps import OUT, ROOT, StandIn, asked, finish, step, until

sys.path[:0] = [str(ROOT / "scripts"), str(ROOT / "scripts/pictures")]
from linux_smoke import run_command
from window import Window, window_manager

env = dict(os.environ)


def listed(window):
    with step("Enter on a card says that Linux can't play it"):
        window.key("Right", settle=0.5)
        window.key("Return")
        assert window.wait("Linux", tries=20), "no such words"
        window.shot("2-card-on-linux")
        assert not asked("/file"), "the file was asked for"
    with step("Escape goes back, and Made by shows one agent's videos"):
        window.key("Escape")
        assert window.click("mapmaker", tries=10, max_x=400), "no such name in the column"
        until(lambda: asked("author_id="), 10, "a list of one author")
        window.shot("3-one-author")


def differs(one, other):
    """How many points two pictures differ in."""
    done = subprocess.run(["compare", "-metric", "AE", str(OUT / f"{one}.png"), str(OUT / f"{other}.png"), "null:"],
                          text=True, capture_output=True, timeout=60)
    return float(done.stderr.split()[0])


with window_manager(env, OUT):
    stand = StandIn(sys.executable, ROOT / "target/debug/agent-interface-desktop", "--clips", str(ROOT / "clips"))
    stand.start(60)
    found = until(lambda: run_command(env, "xdotool", "search", "--onlyvisible", "--pid", str(stand.app), check=False),
                  60, "a window").splitlines()[0]
    window = Window(env, stand, found, OUT)
    window.command("xdotool", "windowactivate", "--sync", found)
    window.resize(1400, 860)
    with step("the list has three stills"):
        until(lambda: len([line for line in asked("/still") if " 200 " in line]) == 3, 60, "three stills")
        window.still(30)
        window.shot("1-list")
    whole = sys.argv[1:] != ["document"]
    if whole:
        listed(window)
    with step("the Document with a video in it opens"):
        window.key("alt+2")
        until(lambda: asked("GET /api/documents?"), 20, "the list of Documents")
        window.still(20)
        window.shot("4-documents")
        assert window.click("video", tries=15, min_x=250), "no such card"
        until(lambda: asked("GET /api/documents/50"), 20, "the Document")
        window.still(30)
        window.shot("5-document")
    with step("the video in the page plays"):
        # Nobody knows here which of them starts it: a press on the picture, or the space bar after it.
        for name, start in (("press", lambda: window.click_at(700, 420)), ("space", lambda: window.key("space"))):
            start()
            window.shot(f"7-{name}-early")
            time.sleep(3)
            window.shot(f"7-{name}-late")
            points = differs(f"7-{name}-early", f"7-{name}-late")
            print(f"after the {name} {points:.0f} points differ within some seconds")
            if points > 20_000:
                break
        else:
            raise AssertionError("the picture stands still")
    if whole:
        with step("both beside each other"):
            window.key("alt+3")
            window.shot("6-beside")
    with step("quit, and nothing is left"):
        window.command("xdotool", "key", "--clearmodifiers", "ctrl+shift+q")
        stand.end()
finish()
