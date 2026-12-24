"""Who has the keyboard once a Document's page was pressed, asked of the real app.
For this check alone; it never lands:

    keys_over_page.py OUT START

Five starts that do not depend on each other:
    away      another window takes the focus and the app's window gets it back: by its manager, by
              a press in the page, in the terminal, in the sidebar and in another page; and Settings
              beside a pressed page is left by the app itself meanwhile, as once a setup is done
    notice    a page nobody pressed says it was
    settings  Settings kept open by a theme edit is left by Escape from a pressed page, and asked
              there to close or to quit, which it answers with a question; the window manager's keys
              are held as a finger holds them
    second    Settings asked for from a pressed page in the second window, and from the first one
    chords    Close pane and Close tab from a pressed page
Each step says where X's focus is, who heard the keys and which pages have keys selected. A
CONTROL that fails makes the start worthless. SHOWN is a fault the start was made to find.
Run it under xvfb-run and dbus-run-session.
"""
import hashlib
import http.server
import json
import os
from pathlib import Path
import re
import socketserver
import sqlite3
import subprocess
import sys
import tempfile
import time
from contextlib import closing

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "scripts"), str(ROOT / "scripts/pictures")]
from linux_smoke import prepare_profile_env, send_json, start_unix_server, terminate_processes, wait_for, write_library
from window import Window, open_window, window_manager

START = sys.argv[2]
OUT = ROOT / sys.argv[1] / START
OUT.mkdir(parents=True, exist_ok=True)
SIZE = (1700, 900)
# The app opens many connections at once; with the usual 5 some are refused.
socketserver.ThreadingUnixStreamServer.request_queue_size = 64

# Long enough for the terminal's control before it.
NOTICE = """<script>setTimeout(() => window.ipc.postMessage("focus"), 60000)</script>"""
HTML = """<h1>MEADOWPAGE</h1><p><label for="field">PRESSHERE</label>
<input id="field" oninput="said.textContent = this.value"></p><h1 id="said"></h1>
<h2 id="mark" style="position: fixed; top: 0; right: 60px">STILL</h2>
<script>addEventListener("scroll", () => mark.textContent = scrollY > 0 ? "SCROLLED " + Math.round(scrollY) : "STILL")</script>
""" + (NOTICE if START == "notice" else "") + "<p>A paragraph of the page.</p>" * 60
AUTHOR = dict(agent_id="a" * 32, name="mapmaker", status="active", responsible=True)
ABOUT = dict(id=1, document_id="d" * 32, author_id=AUTHOR["agent_id"], author_name="mapmaker", agent_name="mapmaker",
             title="Orchard notes", created_at="2026-01-01T00:00:00Z", content_bytes=len(HTML),
             content_sha256=hashlib.sha256(HTML.encode()).hexdigest(), supersedes_id=None, superseded_by=None)


def service(served):
    class Service(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path, status, body = self.path.split("?", 1)[0], 200, dict(items=[], has_more=False, next_cursor=None, next_before_id=None)
            if path == "/health":
                body = dict(status="ok", version="0.5.2")
            elif path == "/api/profile":
                body = served
            elif path == "/api/documents":
                body["items"] = [ABOUT]
            elif path == "/api/documents/1":
                body = dict(ABOUT, html=HTML)
            elif path == f"/api/documents/{ABOUT['document_id']}/revisions":
                body["items"] = [dict(revision_id="1", label="rev 1", **{
                    name: ABOUT[name] for name in ("created_at", "author_id", "author_name", "agent_name")})]
            elif path.startswith(("/api/conversations", "/api/stream")):
                status, body = 404, {}
            send_json(self, status, body)

        def do_POST(self):
            self.rfile.read(int(self.headers.get("Content-Length", 0)))
            send_json(self, 404, {})

        def log_message(self, *_):
            pass

    return Service


def told():
    """What the app told for this check."""
    return [line for line in (OUT / "app.txt").read_text(errors="replace").splitlines() if line.startswith("check: ")]


def in_order(keys, word):
    """Whether `keys` are those of `word` in order, some of them heard once more, in order too
    and each after its first time."""
    # How much of the word was heard, and up to where it was heard once more.
    ways = {(0, 0)}
    for key in keys:
        ways = {(first + 1, again) for first, again in ways if word[first:first + 1] == key} | {
            (first, at + 1) for first, again in ways for at in range(again, first) if word[at] == key}
    return any(first == len(word) for first, _ in ways)


class Asked:
    """The steps the starts are made of, and what they found."""

    # Places in the window: the terminal's pane, and the page where nothing stands.
    BESIDE, PAGE = (500, 600), (1550, 600)
    # Settings lies over the middle of the window, with its header here.
    HEADER = dict(min_x=850, max_y=450)

    def __init__(self, window, tmux, library):
        self.window, self.tmux, self.library = window, tmux, library
        self.lines, self.failed, self.elsewhere = [], [], None
        self.names = {int(window.id): "the app's window"}
        self.since = 0

    def control(self, holds, what):
        self.lines.append(f"    control {'holds' if holds else 'FAILS'}: {what}")
        if not holds:
            self.failed.append(f"CONTROL: {what}")
        return holds

    def wanted(self, holds, what):
        self.lines.append(f"    {'as it should be' if holds else 'SHOWN, NOT SO'}: {what}")
        if not holds:
            self.failed.append(f"SHOWN: not so: {what}")
        return holds

    def pressed(self):
        """The page pressed last, as X knows it."""
        lines = [line for line in told() if "pressed page" in line]
        return int(lines[-1].rsplit(" ", 1)[1], 16) if lines else None

    def who(self, id):
        if id in self.names:
            return self.names[id]
        if id == self.pressed():
            return "the pressed page"
        return f"a page not pressed last ({id:#x})" if f"page {id:#x}" in " ".join(told()) else f"another window ({id:#x})"

    def focus(self):
        return self.who(int(self.window.command("xdotool", "getwindowfocus", "-f")))

    def selected(self):
        """Which pages the server had keys selected on when the app last asked it."""
        now = {}
        for line in told():
            if found := re.search(r"selected on page (\S+): (.*)", line):
                now[self.who(int(found[1], 16))] = "keys" if "KeyPress=true" in found[2] else "no keys"
        return ", ".join(f"{keys} on {page}" for page, keys in now.items()) or "never asked"

    def to_gtk(self):
        """Which page's window GTK takes for the one with the focus, as last told."""
        at = [line for line in told() if "to GTK the focus is at" in line]
        found = re.findall(r"0x[0-9a-f]+", at[-1]) if at else []
        return " and ".join(self.who(int(id, 16)) for id in found) or "no page"

    def tells(self, what, seconds=20):
        """The app's line of `what`, told since the last keys typed and the last line waited for,
        or none within that time."""
        def line():
            return next(((number, line) for number, line in enumerate(told()) if number >= self.since and what in line), None)

        found = self.window.poll(line, seconds)
        if found:
            self.since = found[0] + 1
            return found[1]
        return None

    def taken_back(self, since):
        """How the app took the keyboard back from a page since then, and where the focus was."""
        return "".join(f"; {line.removeprefix('check: ')}" for line in told()[since:] if "taken back" in line)

    def typed(self, what, *command, at=None, window=None, hold=None):
        """What each heard of this, typed with the pointer at `at` of the window, or of the key to
        `hold` as a finger does."""
        window = window or self.window
        if at:
            window.command("xdotool", "mousemove", "--window", window.id, *map(str, at))
            time.sleep(0.7)
        since, focus, to_gtk = len(told()), self.focus(), self.to_gtk()
        self.since = since
        meanwhile = ""
        if hold:
            window.command("xdotool", "keydown", hold)
            time.sleep(0.2)
            meanwhile = f"; while it was held X's focus was at {self.focus()}, to GTK at {self.to_gtk()}"
            time.sleep(0.1)
            window.command("xdotool", "keyup", hold)
            command = "held", hold
        else:
            window.command("xdotool", *command)
        time.sleep(1.5)
        heard, active = {}, None
        for line in told()[since:]:
            if found := re.search(r"window (\d+) heard (\S+); active: (\S+)", line):
                heard.setdefault(f"window {found[1]}", []).append(found[2])
                active = found[3]
            elif found := re.search(r"page (\S+) heard (\S+)", line):
                heard.setdefault(self.who(int(found[1], 16)), []).append(found[2])
        heard = {who: " ".join(keys) for who, keys in heard.items()}
        window.grab(OUT / f"{len(self.lines):02}-{re.sub('[^a-z]+', '-', what.lower())}.png")
        self.lines.append(f"{what} ({' '.join(command)}): X's focus was at {focus}, to GTK at {to_gtk}; "
                          + ("; ".join(f"{who} heard {keys}" for who, keys in heard.items()) or "nobody heard it")
                          + (f"; to the app window {active} was the active one" if active else "")
                          + meanwhile + self.taken_back(since) + f"; now {self.selected()}")
        return heard

    def word(self, what, word, **where):
        return self.typed(what, "type", "--delay", "60", word, **where)

    def key(self, what, key, **where):
        return self.typed(what, "key", key, **where)

    def hold(self, what, key, **where):
        return self.typed(what, hold=key, **where)

    def by_page(self, heard, word):
        """Whether the pressed page alone heard `word`. WebKit sends a key it did nothing with
        round once more, so the page may hear one twice, the second time after later ones too."""
        return set(heard) == {"the pressed page"} and in_order(heard["the pressed page"].split(), word)

    def open_page(self, window=None, **part):
        """The Document, by a press on its card: the page itself is not pressed."""
        window = window or self.window
        card = window.wait("Orchard", tries=40, **part)
        assert card, f"no Orchard in the list at {part}"
        window.click_on(card)
        assert window.wait("MEADOWPAGE", tries=40, **part), f"the Document did not open at {part}"

    def press_page(self, at, window=None):
        window, before = window or self.window, len(told())
        window.click_at(*at, settle=1)
        self.control(any("pressed page" in line for line in told()[before:]) and self.focus() == "the pressed page",
                     f"a press at {at} in the page gives it X's focus; to GTK it is at {self.to_gtk()}")

    def terminal_shows(self, word):
        return word in self.tmux("capture-pane", "-p", "-t", "typing")

    def terminal_at(self):
        found = self.window.wait("TERMINALREADY", tries=20, max_x=770)
        assert found, "the terminal is not there"
        return self.window.middle(found)

    # The starts.

    def away(self):
        window, page = self.window, dict(min_x=778)
        self.terminal_at()
        self.open_page(**page)
        label = window.wait("PRESSHERE", tries=20, **page)
        assert label, "the page's field was not found"
        field = label["left"] + label["width"] + 60, label["top"] + label["height"] // 2

        def leave():
            """Another window takes the focus, as its manager gives it."""
            if self.elsewhere is None:
                with (OUT / "elsewhere.txt").open("w") as log:
                    self.elsewhere = subprocess.Popen(
                        ["stdbuf", "-oL", "xev", "-name", "elsewhere", "-geometry", "300x200", "-event", "keyboard", "-event", "focus"],
                        env=window.env, stdout=log, stderr=subprocess.STDOUT)
                id = wait_for(lambda: window.command("xdotool", "search", "--name", "^elsewhere$", check=False), "elsewhere", 20)
                self.names[int(id.splitlines()[0])] = "elsewhere"
                # Out of the way of every press in the app's window, its sidebar too.
                window.command("xdotool", "windowmove", id.splitlines()[0], "3200", "0")
            else:
                id = next(id for id, name in self.names.items() if name == "elsewhere")
                window.command("xdotool", "windowactivate", "--sync", str(id))
            time.sleep(1)
            self.control(self.focus() == "elsewhere", f"another window has X's focus; to GTK it is at {self.to_gtk()}")

        def back():
            window.command("xdotool", "windowactivate", "--sync", window.id)
            time.sleep(1)
            self.lines.append(f"back in the app's window: X's focus is at {self.focus()}, to GTK at {self.to_gtk()}")

        def top():
            window.scroll(*self.PAGE, up=True, times=25)
            assert window.wait("STILL", tries=8, max_y=200, **page), "the page did not go back to its top"

        def scrolled():
            return bool(window.wait("SCROLLED", tries=6, max_y=200, **page))

        leave()
        self.control(not self.key("while another window has the focus", "q"), "neither the app nor the page hears its keys")
        back()
        self.key("back, a page nobody pressed, pointer beside it", "space", at=self.BESIDE)
        self.control(scrolled(), "the reader's Space scrolls it")
        top()

        def in_field():
            self.press_page(field)
            window.key("ctrl+a", "BackSpace", settle=0.5)

        in_field()
        self.control(self.by_page(self.word("pressed, pointer beside the page", "harbor", at=self.BESIDE), "harbor"),
                     "a pressed page hears its word with the pointer beside it")
        leave()
        back()
        self.wanted(self.by_page(self.word("back, a pressed page, pointer beside it", "mango", at=self.BESIDE), "mango"),
                    "back in the window, the pressed page has the letters with the pointer beside it")
        in_field()
        leave()
        back()
        self.wanted(self.by_page(self.word("back, a pressed page, pointer over it", "papaya", at=self.PAGE), "papaya"),
                    "back in the window, the pressed page has the letters with the pointer over it")

        # Out of its field, Space scrolls it.
        self.press_page(self.PAGE)
        self.key("pressed, pointer beside the page", "space", at=self.BESIDE)
        self.control(scrolled(), "Space scrolls a pressed page with the pointer beside it")
        top()
        for place, at in (("beside", self.BESIDE), ("over", self.PAGE)):
            self.press_page(self.PAGE)
            leave()
            back()
            self.key(f"back, a pressed page, pointer {place} it", "space", at=at)
            self.wanted(scrolled(), f"back in the window, Space scrolls the pressed page with the pointer {place} it")
            top()

        # The press that brings the window back is one in the page, or one beside it.
        in_field()
        leave()
        window.click_at(*field, settle=1)
        self.lines.append(f"back by a press in the page: X's focus is at {self.focus()}")
        self.wanted(self.by_page(self.word("back by a press in the page, pointer beside it", "lantern", at=self.BESIDE), "lantern"),
                    "the press that brings the window back gives the page the letters")
        leave()
        window.click_at(*self.BESIDE, settle=1)
        self.lines.append(f"back by a press in the terminal: X's focus is at {self.focus()}")
        self.word("back by a press in the terminal, pointer over the page", "cherry", at=self.PAGE)
        self.wanted(self.terminal_shows("cherry"), "the press that brings the window back gives the terminal the letters")

        # On the name of the tab that is shown, whose page stays the chosen pane.
        in_field()
        leave()
        assert window.click("Gardening", tries=10, max_x=260), "no tab in the sidebar"
        self.lines.append(f"back by a press in the sidebar: X's focus is at {self.focus()}")
        heard = self.word("back by a press in the sidebar, pointer over the page", "olive", at=self.PAGE)
        self.wanted(heard.keys() == {"window 1"}, "the press that brings the window back in the sidebar leaves the page no letters")

        # Two pages side by side, in the other tab. The one not pressed last is pressed.
        assert window.click("Harvest", tries=10, max_x=260), "no second tab in the sidebar"
        self.open_page(min_x=280, max_x=770)
        self.open_page(**page)
        self.press_page(self.BESIDE)
        left = self.pressed()
        leave()
        window.click_at(*self.PAGE, settle=1)
        self.lines.append(f"back by a press in the other page: X's focus is at {self.focus()}")
        self.control(self.pressed() not in (None, left), "the other page heard the press")
        for place, at in (("the page pressed before", self.BESIDE), ("the page itself", self.PAGE)):
            self.wanted(self.by_page(self.word(f"back by a press in the other page, pointer over {place}", "cedar", at=at), "cedar"),
                        f"the press that brings the window back gives the other page the letters with the pointer over {place}")

        # The other tab again, with the terminal. The app leaves Settings while another window is in front.
        assert window.click("Gardening", tries=10, max_x=260), "no first tab in the sidebar"
        at = self.terminal_at()
        for edited, there, here in ((False, "grape", "melon"), (True, "quince", None)):
            how = "with an unsaved edit" if edited else "with nothing unsaved"
            window.click_at(*at, settle=1)
            self.key(f"Settings asked for, to be left {how}", "ctrl+comma")
            assert self.tells("Settings opened"), "Settings did not open"
            if edited:
                self.customize(window)
                self.key("an edit of the theme", "space")
                if not self.control(self.tells("the theme's text changed"), "the theme has an edit that is not saved"):
                    return
            (HOOKS / "under-way").touch()
            self.press_page(self.PAGE)
            leave()
            self.since = since = len(told())
            (HOOKS / "done").touch()
            if not self.control(self.tells("Settings asks about the edit" if edited else "Settings closed"),
                                f"done, the setup leaves Settings {how}"):
                return
            time.sleep(1)
            self.lines.append(f"Settings left by itself {how}: X's focus is at {self.focus()}{self.taken_back(since)}")
            self.wanted(self.focus() == "elsewhere", f"left by itself {how}, Settings leaves X's focus at the other window")
            heard = self.word(f"Settings left by itself {how}, pointer over the page", there, at=self.PAGE)
            self.wanted(not heard, f"left by itself {how}, Settings leaves the other window the letters")
            back()
            if not edited:
                self.word("back once Settings was left by itself, pointer over the page", here, at=self.PAGE)
                self.wanted(self.terminal_shows(here), "back in the window, the terminal has the letters, not the page pressed before")
                continue
            self.key("back where Settings asks by itself, pointer over the page", "space", at=self.PAGE)
            self.wanted(self.tells("the theme's text changed", 5), "back in the window, Settings has the letters, not the page pressed before")

    def notice(self):
        window = self.window
        at = self.terminal_at()
        self.open_page(min_x=778)

        def notices():
            return [line for line in told() if "notice" in line]

        window.click_at(*at, settle=1)
        self.word("a terminal in use", "mango", at=self.BESIDE)
        self.control(self.terminal_shows("mango") and not notices(), "the terminal gets its word before the page's notice")
        wait_for(notices, "the page's notice", 120)
        time.sleep(2)
        self.lines.append("the page nobody pressed: " + "; ".join(line.removeprefix("check: ") for line in notices()))
        self.control(self.pressed() is None, "nobody pressed the page")
        self.wanted(len(notices()) == 1, "the notice of a page nobody pressed chooses no pane")
        self.word("the terminal after the notice", "papaya", at=self.BESIDE)
        self.wanted(self.terminal_shows("papaya"), "the terminal keeps the letters after the notice")
        window.click_at(*at, settle=1)
        self.word("the terminal pressed again", "lemon", at=self.BESIDE)
        self.control(self.terminal_shows("lemon"), "pressed again, the terminal gets its word")

    def customize(self, window):
        """The text of a copy of the theme in use, open in Settings and not changed yet."""
        assert window.click("Customize", tries=20, **self.HEADER), "Settings has no Customize"
        assert self.tells("the theme's text opened"), "the theme's text did not open"

    def settings(self):
        window = self.window
        at = self.terminal_at()
        self.open_page(min_x=778)
        for page, word in ((False, "mango"), (True, "papaya")):
            beside = "after a press in the page" if page else "with no press in the page"
            window.click_at(*at, settle=1)
            self.key(f"Settings asked for from the terminal, {beside}", "ctrl+comma")
            assert self.tells("Settings opened"), "Settings did not open"
            # The second time the theme in use is itself a copy: of that one a copy is made.
            self.customize(window)
            self.key("an edit of the theme", "space")
            if not self.control(self.tells("the theme's text changed"), "the theme has an edit that is not saved"):
                return
            if page:
                self.press_page(self.PAGE)
            self.key(f"the first Escape {beside}", "Escape", at=self.BESIDE)
            if not self.control(self.tells("Settings asks about the edit"), "Settings asks about the theme edit"):
                return
            self.key(f"the second Escape {beside}", "Escape", at=self.BESIDE)
            if not self.control(self.tells("Settings closed"), "the second Escape closes Settings"):
                return
            time.sleep(1)
            self.word(f"the terminal once Settings was left, {beside}", word, at=self.BESIDE)
            (self.wanted if page else self.control)(
                self.terminal_shows(word), f"Settings left, the terminal that had the letters gets them back, {beside}")

        # Its question names Ctrl+S, which the theme's text alone hears.
        for how, key in (("Escape", "Escape"), ("Quit", "ctrl+shift+q"), ("the window manager's close", "alt+F4")):
            window.click_at(*at, settle=1)
            self.key(f"Settings asked for, before {how}", "ctrl+comma")
            assert self.tells("Settings opened"), "Settings did not open"
            self.customize(window)
            self.key(f"an edit of the theme, before {how}", "space")
            if not self.control(self.tells("the theme's text changed"), "the theme has an edit that is not saved"):
                return
            self.press_page(self.PAGE)
            if key == "alt+F4":
                # Another key of its manager's, which does nothing to the focus: what a grab is to each.
                self.hold("a key the window manager has for itself", "alt+F6", at=self.BESIDE)
                self.control(self.focus() == "the pressed page", "that key let go, X's focus is still at the page")
                self.hold(f"{how} from the pressed page", key, at=self.BESIDE)
            else:
                self.key(f"{how} from the pressed page", key, at=self.BESIDE)
            asks = self.tells("Settings asks about the edit")
            if not asks and key == "alt+F4":
                self.lines.append("    NOT ANSWERED: the window manager did not hear Alt+F4, or the app nothing of it")
                return
            if not self.control(asks, f"asked by {how}, Settings asks about the theme edit"):
                return
            time.sleep(1)
            # A space leaves the text a theme, or Ctrl+S would not save it.
            self.key(f"a letter, asked by {how}, pointer over the page", "space", at=self.PAGE)
            self.wanted(self.tells("the theme's text changed", 5), f"asked by {how} from the page beside it, Settings has the letters")
            self.key(f"Ctrl+S, asked by {how}, pointer over the page", "ctrl+s", at=self.PAGE)
            self.wanted(self.tells("the theme's text saved", 5), f"asked by {how} from the page beside it, Settings has the chord it names")
            self.key(f"Escape after {how}", "Escape", at=self.BESIDE)
            if not self.tells("Settings closed", 5):
                self.key(f"Escape after {how} once more", "Escape", at=self.BESIDE)
                if not self.control(self.tells("Settings closed"), "Escape closes Settings"):
                    return
            time.sleep(1)

    def second(self):
        first, page = self.window, dict(min_x=280)
        assert first.wait("Orchard", tries=40, **page), "no Orchard in the first window"
        first.command("xdotool", "windowmove", first.id, "0", "0")

        def windows():
            return first.command("xdotool", "search", "--onlyvisible", "--pid", str(first.app.pid)).splitlines()

        known = set(windows())
        first.key("ctrl+shift+n")
        id = wait_for(lambda: [id for id in windows() if id not in known], "a second window", 60)[0]
        second = Window(first.env, first.app, id, OUT)
        self.names |= {int(first.id): "the first window", int(id): "the second window"}
        # The number the app told the first window's own keys with.
        number_of_first = re.search(r"window (\d+) heard", self.tells("heard ctrl-shift-n"))[1]
        second.command("xdotool", "windowactivate", "--sync", id)
        second.command("xdotool", "windowmove", id, "1800", "0")
        second.resize(*SIZE)
        self.open_page(second, **page)

        def stands():
            """The window Settings opened in, as the app told it since it was asked for."""
            line = self.tells("Settings opened in window")
            return "no window" if not line else "the first window" if line.split()[-1] == number_of_first else "the second window"

        # Without Settings anywhere, asked for from the page in the second window.
        self.press_page(self.PAGE, second)
        self.key("Settings asked for from the page pressed in the second window", "ctrl+comma", window=second)
        at = stands()
        for window in (first, second):
            window.grab(OUT / f"asked-from-the-page-{self.names[int(window.id)].split()[1]}.png")
        self.wanted(at == "the second window", f"Settings opens in the window it was asked for in; it stands in {at}")
        if at != "no window":
            shut = first if at == "the first window" else second
            shut.command("xdotool", "windowactivate", "--sync", shut.id)
            shut.key("Escape")
            self.control(self.tells("Settings closed"), "Escape closes Settings")

        # The same with the app's keyboard: a press on the tab's name.
        second.command("xdotool", "windowactivate", "--sync", second.id)
        assert second.click("Gardening", tries=10, max_x=260), "no tab in the second window"
        # As the app numbers its windows.
        number, *_ = self.key("Settings asked for with the app's keyboard in the second window", "ctrl+comma", window=second)
        at = stands()
        if not self.control(at == "the second window", f"Settings opens in the second window; it stands in {at}"):
            return

        # Kept open there by a theme edit, and asked for again from the page beside it.
        over = (850, 500)

        def kept_open(word):
            """An edit of the theme, which also takes back what Settings asked about the one before
            it. Then the page beside Settings is pressed."""
            holds = self.word("the theme's text in the second window", word, at=over, window=second) == {number: word}
            self.control(self.tells("the theme's text changed") and holds, "Settings has the letters, and an edit that is not saved")
            self.press_page(self.PAGE, second)
            self.control(self.by_page(self.word("the page beside Settings, pressed", "b", at=over, window=second), "b"),
                         "the pressed page has the letters, Settings kept open")

        def asked_again(how):
            for place, at in (("Settings", over), ("the page", self.PAGE)):
                heard = self.word(f"after that, pointer over {place}", "mango", at=at, window=second)
                self.wanted(heard == {number: "m a n g o"},
                            f"asked for again {how}, Settings has the letters with the pointer over {place}")

        self.customize(second)
        kept_open("a")
        self.key("Settings asked for again from the page beside it", "ctrl+comma", at=over, window=second)
        self.wanted(not self.tells("Settings asks about the edit", 3), "asked for again, Settings does not take it for leaving")
        asked_again("from the page beside it")

        # Asked for from the other window, with the app's keyboard there.
        second.click_at(*over, settle=1)
        kept_open("c")
        first.command("xdotool", "windowactivate", "--sync", first.id)
        assert first.click("Gardening", tries=10, max_x=260), "no tab in the first window"
        heard = self.key("Settings asked for from the first window", "ctrl+comma", window=first)
        self.control(set(heard) == {f"window {number_of_first}"} and self.tells("Settings stays in its window"),
                     "asked for from the first window, Settings stays in the second, kept by its edit")
        time.sleep(1)
        asked_again("from the first window")

    def chords(self):
        window = self.window

        def saved():
            """How many panes each tab has, as the app saved them."""
            def panes(tree):
                return panes(tree["first"]) + panes(tree["second"]) if "first" in tree else 1

            with closing(sqlite3.connect(self.library / "layouts.db", timeout=10)) as db:
                value = json.loads(db.execute("SELECT value FROM terminal_layout").fetchone()[0])
            return {tab["name"]: panes(tab["tree"]) for tab in value["workspaces"][0]["tabs"]}

        for tab, chord, page, left in (("Gardening", "ctrl+shift+w", False, 1), ("Harvest", "ctrl+shift+w", True, 1),
                                       ("Sowing", "ctrl+alt+shift+w", False, None), ("Weeding", "ctrl+alt+shift+w", True, None)):
            assert window.click(tab, tries=20, max_x=260), f"no tab {tab}"
            self.open_page(min_x=280 if left is None else 990)
            if page:
                self.press_page(self.PAGE)
            before = saved()
            closed = {each: panes for each, panes in (before | {tab: left}).items() if panes}
            what = "Close pane" if left else "Close tab"
            how = "from a pressed page" if page else "with the app's keyboard"
            self.key(f"{what} {how}", chord)
            window.poll(lambda: saved() == closed, 10)
            self.lines.append(f"    panes in each tab before: {before}; after: {saved()}")
            judge = self.wanted if page else self.control
            judge(saved() == closed, f"{what} closes it {how}")
            # Nothing pressed or brought in front in between.
            focus = self.focus()
            self.lines.append(f"{what} {how}: X's focus is at {focus}")
            judge(focus == "the app's window", f"{what} {how} leaves X's focus at the app's window")
            heard = self.word(f"{what} {how}, then letters", "olive")
            judge(heard.keys() == {"window 1"}, f"{what} {how} leaves the app the letters")


def documents(id):
    return dict(id=id, agent=None, view="reports", view_feed="documents")


def tabs(sessions, root):
    """The tabs of that start, the first of them shown."""
    def tab(number, name, first=None):
        """A tab with a list of Documents, and on its left what is asked for."""
        id = f"0000000000{number}"
        tree = documents(f"{id}1") if first is None else dict(
            id=f"{id}3", direction="right", ratio=0.5 if START == "chords" else 0.35, first=dict(first, id=f"{id}2"), second=documents(f"{id}1"))
        return dict(id=f"{id}0", name=name, focus=f"{id}1", tree=tree)

    if START == "second":
        return [tab(1, "Gardening")]
    if START == "chords":
        return [tab(1, "Gardening", documents("")), tab(2, "Harvest", documents("")), tab(3, "Sowing"), tab(4, "Weeding"), tab(5, "Resting")]
    beside = tab(1, "Gardening", dict(agent="typing", source_socket=sessions, cwd=str(root)))
    return [beside, tab(2, "Harvest", documents(""))] if START == "away" else [beside]


# What the app is told by files, in place of a setup.
HOOKS = OUT / "hooks"
HOOKS.mkdir(exist_ok=True)

with window_manager(dict(os.environ), OUT), tempfile.TemporaryDirectory(prefix="keys-", ignore_cleanup_errors=True) as directory:
    root = Path(directory)
    env, served, socket = prepare_profile_env(root, extra_pop_keys=("WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS",))
    env["KEYS_CHECK"] = str(HOOKS)
    # The app attaches only sessions of the tmux server that the served profile names.
    sessions = str(root / "tmux/profile.sock")

    def tmux(*args):
        return subprocess.run(["tmux", "-S", sessions, "-f", "/dev/null", *args], env=env, text=True,
                              capture_output=True, timeout=10, check=True).stdout

    tmux("new-session", "-d", "-s", "typing", "-x", "80", "-y", "40", "printf 'TERMINALREADY\\n'; exec cat")
    server = start_unix_server(socket, service(served))
    shown = tabs(sessions, root)
    library = write_library(root, dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Sample space", profile_id=served["profile_id"], selected=shown[0]["id"], tabs=shown)]))
    asked, quits = None, True
    try:
        with open_window(ROOT, env, library, OUT, SIZE) as window:
            asked = Asked(window, tmux, library)
            try:
                getattr(asked, START)()
            except Exception as error:
                asked.failed.append(f"CONTROL: {type(error).__name__}: {error}")
                window.grab(OUT / "failed.png")
            # Should a theme edit still be there, the first asks about it.
            window.command("xdotool", "key", "--clearmodifiers", "ctrl+shift+q")
            time.sleep(2)
    except subprocess.TimeoutExpired:
        quits = False
    finally:
        if asked and asked.elsewhere:
            terminate_processes(asked.elsewhere)
        server.shutdown()
        server.server_close()
        tmux("kill-server")
    if START == "chords":
        asked.wanted(quits, "the app quits by its keys, nothing pressed since its page was closed")
    elif not quits:
        asked.lines.append("the app did not quit by its keys")
    lines = asked.lines + ["", *(asked.failed or ["nothing the start was made to find showed, and every control held"])]
    (OUT / "keys.txt").write_text("\n".join(lines) + "\n")
    print(*lines, sep="\n", flush=True)
    assert not asked.failed, asked.failed
