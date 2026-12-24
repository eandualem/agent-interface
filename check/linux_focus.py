"""Whose the keyboard is when a Document's page asks for a video by itself while a person works in
another application, and after what a person does in the app. With CHECK_CURE the app gives the keys
back only if the page has them."""
import os
import subprocess
import time

from steps import OUT, finish, step, until
from linux_window import CARD, app, env, open_document, told

typed = OUT / "typed.txt"


def parents(id):
    """The windows from this one up to the root."""
    while id > 1:
        yield id
        tree = subprocess.run(["xwininfo", "-tree", "-id", str(id)], env=env, text=True, capture_output=True, timeout=15).stdout
        above = [line for line in tree.splitlines() if "Parent window id:" in line]
        id = int(above[0].split("id:")[1].split()[0], 16) if above else 0


def holder():
    """Who has the keyboard: the app's own window, its page, the xterm, or nobody known."""
    id = int(subprocess.run(["xdotool", "getwindowfocus", "-f"], env=env, text=True, capture_output=True, timeout=15).stdout or 0)
    chain = list(parents(id))
    if int(window.id) in chain:
        return "app" if id == int(window.id) else "page"
    return "xterm" if set(terminals) & set(chain) else f"window {id}"


def has(who):
    end = time.monotonic() + 3
    while (now := holder()) != who:
        assert time.monotonic() < end, f"the keys are not with the {who}, but with: {now}"
        time.sleep(0.1)


def write(word):
    window.command("xdotool", "type", "--delay", "40", word)
    window.command("xdotool", "key", "Return")
    time.sleep(0.5)


def seen(word):
    return window.wait(word, tries=15, min_x=280, min_y=100)


with app() as window:
    terminal = subprocess.Popen(["xterm", "-geometry", "60x30+1430+100", "-e", "sh", "-c", f'cat > "{typed}"'], env=env)
    terminals = [int(id) for id in until(lambda: subprocess.run(
        ["xdotool", "search", "--onlyvisible", "--class", "xterm"], env=env, text=True, capture_output=True, timeout=15).stdout,
        20, "the xterm").split()]
    time.sleep(1)
    print("app", window.id, "xterm", terminals, subprocess.run(
        ["xdotool", "getwindowgeometry", window.id], env=env, text=True, capture_output=True).stdout.replace("\n", " "))
    window.command("xdotool", "windowactivate", "--sync", window.id)
    with step("the Document with a card opens, and a press on the page gives it the keys"):
        open_document(window, CARD, "Open")
        assert window.click("heading", tries=10, min_x=280, min_y=100, settle=0.3), "no heading"
        begun = time.monotonic()
        has("page")
    with step("a press on the xterm gives the keys to it"):
        window.command("xdotool", "mousemove", "1600", "250", "click", "1")
        has("xterm")
        write("before")
        window.shot("1-xterm-has-the-keys", rest=False)
    with step("THE FINDING: the page opens the video, and the xterm keeps the keys"):
        before, trace = len(told()), []
        while time.monotonic() - begun < 16:
            now = holder()
            if not trace or trace[-1][1] != now:
                trace.append((round(time.monotonic() - begun, 1), now))
            time.sleep(0.1)
        print("whose the keys were, by seconds since the press:", trace)
        print("the app said meanwhile:", told()[before:])
        write("after")
        window.command("import", "-window", "root", str(OUT / "2-after.png"))
        print("the xterm got:", typed.read_text().split())
        assert seen("Linux"), "the video did not open, so this shows nothing"
        assert [who for _, who in trace] == ["xterm"], "the keys left it"
        assert typed.read_text().split() == ["before", "after"], "what was typed did not arrive"
    with step("back in the app, Escape shows the Document again"):
        window.command("xdotool", "mousemove", "700", "75", "click", "1")
        time.sleep(1)
        window.key("Escape")
        assert seen("ASKED"), "no Document"
        window.shot("3-document-again")
    with step("CONTROL: a person's press on Open, Escape to the Document, Escape to the list"):
        assert window.click("Open", tries=10, min_x=280, min_y=100), "no button"
        assert seen("Linux"), "the video did not open"
        has("app")
        window.shot("4-opened-by-a-person")
        window.key("Escape")
        assert seen("ASKED"), "no Document"
        window.key("Escape")
        assert window.wait("Orchard", tries=15, min_x=540), "no list"
        window.shot("5-list-again")
    with step("CONTROL: a menu of the bar over a page just pressed takes the keys"):
        open_document(window, CARD, "Open")
        assert window.click("PARAGRAPH", tries=10, min_x=280, min_y=100), "no paragraph"
        has("page")
        # The time of this version, at the bar's right, opens the Versions menu, with the author in it.
        assert any(window.click(day, tries=5, min_x=900, max_y=100) for day in ("Today", "Yesterday")), "no version"
        window.shot("6-versions-menu")
        has("app")
        menu = dict(min_x=900, min_y=100, max_y=300)
        assert window.wait("mapmaker", tries=10, **menu), "no menu"
        window.key("Escape")
        window.shot("7-versions-menu-closed")
        assert not window.find("mapmaker", **menu), "the menu is still open"
        assert seen("PARAGRAPH"), "the Document is gone"
    print("all the app said of its focus:", *[line for line in told() if "focus" in line], sep="\n  ")
    terminal.terminate()
    terminal.wait(15)
finish()
