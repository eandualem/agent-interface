#!/usr/bin/env python3
"""Walk a new person's way on a clean Ubuntu or Mac, from the public install command to the first agent.

    walk.py machine OUT     what this machine has before anything is installed
    walk.py bare OUT        take away the app's libraries, curl, tmux and Git; on a Mac Apple's tools too
    walk.py plain OUT       the install command, once and alone: a Mac
    walk.py stopped OUT     the install command there: it stops, and its own command has to be enough
    walk.py libraries OUT   the packages docs/INSTALL.md names first, then the install command
    walk.py start OUT       the installed app, screen after screen

It installs the public release with the command of docs/INSTALL.md as it stands there, and ends
with 1 if the app isn't the release that address names. Each screen is kept in OUT as a numbered
picture with the words read from it, and OUT/steps.md lists them. The walk presses what the screen
offers and types nothing. It runs a command only as the app copies it to the clipboard or as the
installer prints it, never as it was read from a picture. At the first agent it installs a tool,
does what the app says about the sandbox, and starts the agent, as far as that goes without an
account: the agent's own terminal, or a sign-in under way. Anything else ends the walk with 1, and
with the screen it could not leave. A sign-in is kept neither as a picture nor in words, as its
page shows its address. On a Mac it also goes through Apple's own installer, which brings Git.

It installs software and runs commands as root: only for a machine that is thrown away.
"""
from datetime import datetime, timezone
import http.client
import json
import os
from pathlib import Path
import pwd
import re
import socket
import subprocess
import sys
import time
import traceback
import urllib.request

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
USERNS = Path("/proc/sys/kernel/apparmor_restrict_unprivileged_userns")
MAC = sys.platform == "darwin"
ME = pwd.getpwuid(os.getuid())
CORE = f"{ME.pw_dir}/.local/bin/agent-interface"
BUILD = Path(ME.pw_dir) / ("Applications/Agent Interface.app/Contents/Resources" if MAC else ".local/lib/agent-interface") / "BUILD.json"
# A hosted machine puts many tools on PATH that a new person does not have.
PATH = "/usr/bin:/bin:/usr/sbin:/sbin" if MAC else "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
RELEASES = "https://github.com/eandualem/agent-interface/releases"
SESSION = ("DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR", "TMPDIR")


def environment():
    """What a new person's terminal or desktop has, and nothing of the hosted machine's own."""
    return {"HOME": ME.pw_dir, "USER": ME.pw_name, "LOGNAME": ME.pw_name, "SHELL": ME.pw_shell,
            "LANG": "en_US.UTF-8" if MAC else "C.UTF-8", "PATH": PATH,
            **{name: os.environ[name] for name in SESSION if name in os.environ}}


def shell(command, log, *, answer="", seconds=900, terminal=("bash", "-c")):
    """Run `command` as a person types it; what it says goes to the run's log and to `log`."""
    print(f"$ {command}", flush=True)
    # Into the file, not a pipe: it is kept if this hangs, and nothing it leaves running holds it.
    with log.open("a+") as kept:
        print(f"$ {command}", file=kept, flush=True)
        begins = kept.tell()
        try:
            code = subprocess.run([*terminal, command], env=environment(), input=answer, text=True,
                                  stdout=kept, stderr=subprocess.STDOUT, timeout=seconds).returncode
        except subprocess.TimeoutExpired:
            code = f"none within {seconds} s"
        print(f"[exit {code}]\n", file=kept, flush=True)
    with log.open(errors="replace") as kept:
        kept.seek(begins)
        print(kept.read(), flush=True)
    return code


def machine(out):
    log = out / "machine.txt"
    names = "tmux git curl wget claude codex agy opencode node bwrap pasta pkexec"
    # Once on the walk's own PATH, and once as the app asks: through the login shell.
    each = f"for each in {names}; do echo \"$each: $(command -v $each || echo none)\"; done"
    own = ("sw_vers", "csrutil status", "ls -la ~", "ls /usr/local/bin /etc/paths.d") if MAC else (
        "cat /etc/os-release", "sysctl kernel.apparmor_restrict_unprivileged_userns", "systemctl --user is-system-running")
    for command in ("uname -a", "echo $SHELL; echo $PATH", each, f"$SHELL -lc 'echo $PATH; {each}'", *own):
        shell(command, log, seconds=60)
    if USERNS.exists() and USERNS.read_text().strip() != "1":
        # Ubuntu ships with it on; a hosted machine may have turned it off.
        shell(f"sudo sysctl -w kernel.{USERNS.name}=1", log)
    return 0


def bare(out):
    """The machine without what the installer looks for and a new Ubuntu desktop may lack. It has wget.
    A hosted machine brings Git, tmux and curl of its own: taking them away stands in for a plain Ubuntu.
    The guide's other packages stay: the system itself needs some of them, as its boot loader FreeType.
    git-man goes with Git: a hosted machine has a newer one than Ubuntu's, which then can't come back."""
    log = out / "bare.txt"
    if MAC:
        import mac
        return mac.bare(lambda command: shell(command, log))
    for command in ("sudo apt-get update -q", "sudo apt-get install -y -q wget",
                    "sudo apt-get remove -y -q curl git git-man tmux libxkbcommon-x11-0 libwebkit2gtk-4.1-0",
                    "for each in curl tmux git wget; do echo \"$each: $(command -v $each || echo none)\"; done"):
        if code := shell(command, log):
            return code
    if not shell("ldconfig -p | grep -e libxkbcommon-x11.so.0 -e libwebkit2gtk-4.1.so.0", log):
        print("The libraries are still there, so the installer has nothing to miss: this round shows nothing.")
        return 1
    return 0


def no_browser(out):
    """A page the app or a tool opens is noted by its host alone, and opens nowhere: a sign-in's
    address belongs in no picture and no log. Both ways there end so: xdg-open, and a desktop
    portal, which starts the default browser."""
    kept = out / "opened-pages.txt"
    kept.touch()
    kept.chmod(0o666)
    stub = f"""#!/bin/sh
printf '%s %s\\n' "$(date -u +%T)" "$(printf %s "$1" | sed -E 's,^([a-z]+://[^/?#]+).*,\\1,')" >> '{kept}'
exit 0
"""
    subprocess.run(["sudo", "tee", "/usr/local/bin/xdg-open"], input=stub, text=True, check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["sudo", "chmod", "755", "/usr/local/bin/xdg-open"], check=True)
    home, schemes = Path(ME.pw_dir), ("x-scheme-handler/http", "x-scheme-handler/https")
    for file, text in ((home / ".local/share/applications/walk-no-browser.desktop",
                        "[Desktop Entry]\nType=Application\nName=No browser\nExec=/usr/local/bin/xdg-open %u\n"
                        f"MimeType={';'.join(schemes)};\n"),
                       (home / ".config/mimeapps.list",
                        "[Default Applications]\n" + "".join(f"{scheme}=walk-no-browser.desktop\n" for scheme in schemes))):
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
    for scheme in schemes:
        shell(f"gio mime {scheme} | head -1", out / "browser.txt", seconds=20)


def documented(begins):
    """The command block of docs/INSTALL.md that begins so."""
    blocks = re.findall(r"^```sh\n(.*?)^```", (ROOT / "docs/INSTALL.md").read_text(), re.M | re.S)
    return next(block.strip() for block in blocks if block.startswith(begins))


INSTALL = 'sh -c "$(curl '
# What the installer says before the command that adds what is missing.
MISSING = "Add them first, then run the installer again:"


def said(log):
    """What the last command said."""
    return log.read_text(errors="replace").rsplit("\n$ ", 1)[-1]


def stopped(out):
    """The install command where the app's libraries are missing. It stops and prints a command; that
    one alone has to be enough. The guide's list is no way out here: without it this is a dead end."""
    log = out / "install.txt"
    if not shell(documented(INSTALL), log):
        print("The installer did not stop: this machine has the libraries, so the round shows nothing.")
        return 1
    after = said(log).partition(MISSING)[2]
    command = next((line.strip() for line in after.splitlines() if line.startswith("  ")), None)
    if not command:
        print("A dead end: the installer stopped and prints no command that adds what is missing.")
        return 1
    if shell(command, log, answer="y\n"):
        print("A dead end: the command the installer prints fails.")
        return 1
    return installed(shell(documented(INSTALL), log), log)


def plain(out):
    """The install command alone, which is all that the guide asks for on a Mac."""
    log = out / "install.txt"
    return installed(shell(documented(INSTALL), log), log)


def libraries(out):
    """The guide's own order: its packages first, then the install command, once."""
    log = out / "install.txt"
    shell("sudo apt update", log)
    if code := shell(documented("sudo apt install"), log, answer="y\n"):
        return code
    return installed(shell(documented(INSTALL), log), log)


def installed(code, log):
    for when, options in (("a new terminal", "-ic"), ("a terminal after the next login", "-lic")):
        print(f"In {when}:", flush=True)
        shell("command -v agent-interface && agent-interface --version", log, seconds=60, terminal=(ME.pw_shell, options))
    return code


def released():
    """The version that the public address names as the latest."""
    with urllib.request.urlopen(f"{RELEASES}/latest", timeout=30) as page:
        return page.geturl().rsplit("/", 1)[-1].removeprefix("v")


def versions():
    """Which app and which Core this is, for the first lines of the steps, and why it is not the
    pair to be walked, if so."""
    try:
        build = json.loads(BUILD.read_text())
        version, public = build["version"], released()
        app = f"{version}, commit {build['source']}{' with changes' if build['source_dirty'] else ''}; the latest release is {public}"
        wrong = None if version == public else f"the app is {version}, and the latest release {public}"
    except (OSError, ValueError, KeyError) as error:
        app = wrong = f"the app's version is not known ({type(error).__name__}: {error})"
    core = subprocess.run([CORE, "--version"], env=environment(), capture_output=True, text=True).stdout.strip() if Path(CORE).exists() else ""
    return f"App: {app}. Core: {core or 'not known'}.", wrong or (None if core else "Agent Interface Core isn't there")


def now():
    return datetime.now(timezone.utc).strftime("%H:%M:%S")


def asked(profile, path):
    """Core's answer on the profile's own socket, as the app asks it."""
    connection = http.client.HTTPConnection("localhost", timeout=10)
    connection.sock = socket.socket(socket.AF_UNIX)
    connection.sock.settimeout(10)
    connection.sock.connect(profile["socket"])
    connection.request("GET", path, headers={"x-agent-interface-profile-id": profile["profile_id"]})
    answer = connection.getresponse()
    body = answer.read()
    connection.close()
    if answer.status != 200:
        raise OSError(f"GET {path.split('?')[0]}: {answer.status} {body[:300].decode(errors='replace')}")
    return json.loads(body)


def core_says():
    """What Core says of the tools' accounts and of its sandbox right now. Of an account, only
    that there is one."""
    said = [f"asked at {now()} UTC"]
    try:
        listed = subprocess.run([CORE, "profiles", "list", "--json"], env=environment(), capture_output=True, text=True, timeout=20)
        profile = next(each for each in json.loads(listed.stdout)["profiles"] if each["state"] == "serving")
        said.append(f"cannot_confine: {asked(profile, '/health').get('cannot_confine')}")
        for pool in asked(profile, f"/api/runtime-accounts?machine={profile['machine']['id']}")["runtimes"]:
            said.append(json.dumps({"runtime": pool["runtime"], "accounts": len(pool["items"]), "capabilities": pool.get("capabilities")}))
    except Exception as error:
        said.append(f"not read: {type(error).__name__}: {error}")
    return "\n".join([*said, f"answered at {now()} UTC", ""])


# ------------------------------------------------------------------------- the screens

FAILED = r"^(Try again|Couldn.t install.*)$"
# A screen's name, how its title reads, what to press on it, and how long that may take.
# None: the walk ends there. More of the way is added here, screen by screen.
SCREENS = [
    ("terms", r"^Before you start$", r"^Accept$", 60),
    ("tools-missing", r"^Install .*to continue$", r"^Install (tmux|Git)( and (tmux|Git))?$", 900),
    ("core-missing", r"Core isn.t installed$", None, 0),
    ("agents-cannot-start", r"^Agents can.t start yet$", None, 0),
    ("new-or-join", r"^A new profile, or one you have\?$", r"^Set up a new profile$", 60),
    ("name-the-profile", r"^Name your first profile$", r"^Continue$", 360),
    ("orchestrator", r"^Start your orchestrator$", None, 0),
]
# What the first agent's screen says of its tools and its start.
TOOLS = (r"(Not installed|Installing|Installed|Couldn.t install|Not signed in|Signed in|Can.t be used|Check (?:tools )?again"
         r"|^Start(?:ing)?(?! your\b) \S+|^Sign in to |Checking|^Choose a tool|can.t sandbox)")
# The step's main button once it goes on, and what a tool's card says while it can't.
MAIN = r"^(Start(?! your\b) \S+|Sign in to .*)$"
# What the button says while it sees to the sandbox, and what no press here can do.
MEND = r"^(Copy the command|Check again|Restart the service|Restart now)$"
RESTART = r"restart the computer"
HELD = r"Installing|Checking|Can.t be used"
START = (r"^(Start(ing)? \S+|Start a new request|Sign in to .*|Try again)$|can.t sandbox|[Ss]ign.in|browser|https?://"
         r"|didn.t|couldn.t|isn.t free|\(agent_")
# What shows that it came off: the agent's own terminal, or a sign-in whose page there is.
AGENT = r"Claude Code v\d|Not logged in|bypass permissions"
UNDER_WAY = r"Finish in your browser|Copy address|No page opened"
# All of a sign-in, also the card before it and its start, which show no page yet.
SIGN_IN = rf"{UNDER_WAY}|sign-in page|Continue in browser|[Ee]nter (this )?code"
# Where one that came to no page stands, and what the walk says of it.
STUCK = [
    (r"The sign-in (failed|expired|was cancelled)", "the sign-in ended without its page"),
    (r"Continue in browser", "the sign-in is back at the card before it: its start failed"),
    (r"Starting|sign-in page", "the sign-in is still starting, and no page of it came"),
]
LAST = "orchestrator"


class Walk:
    screen = None

    def __init__(self, out, scratch, pair):
        self.out, self.scratch, self.count = out, scratch, 0
        self.table = out / "steps.md"
        self.core = False
        self.table.write_text(f"{pair}\n\n| Step | Time (UTC) | Screen | What was done |\n|---|---|---|---|\n")

    def keep(self, name, done):
        """A numbered picture, the words in it, and a row in the table."""
        self.count += 1
        file = self.out / f"{self.count:02}-{name}"
        taken = now()
        picture = self.scratch / "kept.png"
        lines = self.screen.look(picture)
        words = [line["text"] for line in lines]
        if self.private(lines):
            # Its page shows an address and maybe a code. Neither is kept.
            picture.unlink()
            words = ["(a sign-in may be on the screen: neither its picture nor its words are kept)"]
            if MAC:
                words.append(f"In front: {self.screen.front}")
        else:
            picture.replace(file.with_suffix(".png"))
        file.with_suffix(".txt").write_text("".join(f"{line}\n" for line in words))
        if self.core:
            file.with_suffix(".core.txt").write_text(f"picture taken at {taken} UTC\n{core_says()}")
        with self.table.open("a") as table:
            table.write(f"| {self.count} | {taken} | {name} | {done} |\n")
        print(f"--- {file.name}: {done}\n" + "\n".join(words), flush=True)
        return lines

    def note(self, seen):
        """A row in the table for what no picture says by itself."""
        with self.table.open("a") as table:
            table.write(f"| {self.count} | {now()} | - | {seen} |\n")
        print(seen, flush=True)

    @staticmethod
    def line(lines, pattern):
        return next((line for line in lines if re.search(pattern, line["text"].strip())), None)

    def private(self, lines):
        """Whether this may be a sign-in's page. The sandbox's commands have addresses of their own.
        On a Mac only the window in front is read, and the picture shows those behind it too."""
        if MAC and self.core and self.screen.front != "Agent Interface":
            return True
        return self.line(lines, SIGN_IN) or (self.line(lines, "://") and not self.line(lines, "sandbox"))

    def press(self, line, pattern):
        """The part of `line` that matches: words beside a button may be read as one line with it."""
        text = line["text"].strip()
        begins, ends = re.search(pattern, text).span()
        self.screen.click(line["x"] + line["width"] * (begins + ends) / 2 / len(text), line["y"] + line["height"] / 2)

    def usable(self, lines):
        """Whether a tool can be used. A greyed button reads like one that can be pressed."""
        return not self.line(lines, HELD) and bool(self.line(lines, MAIN + r"|\bInstalled\b|\b(Not s|S)igned in\b"))

    def watch(self, name, pattern, seconds, quiet, done=lambda lines: False):
        """Keep the screen, with the time, whenever its lines like `pattern` change, until
        they are `done` or have stood still for `quiet` seconds. Its last lines."""
        begun = changed = time.monotonic()
        before, lines = None, []
        while time.monotonic() < min(changed + quiet, begun + seconds):
            lines = self.screen.look(self.scratch / "current.png")
            said = [line["text"] for line in lines if re.search(pattern, line["text"])]
            if said != before:
                before, changed = said, time.monotonic()
                shown = "a sign-in" if self.private(lines) else "; ".join(said)
                lines = self.keep(name, f"after {changed - begun:.0f} s: {shown or 'nothing of it'}")
            if done(lines):
                break
            time.sleep(1)
        return lines

    def apples_tools(self):
        """Go through Apple's installer, from its question to its end. Why the walk ends there, if so."""
        from mac import APPLES, ON, apples_window
        before, pressed, missing, end = None, [], None, time.monotonic() + 2400
        while time.monotonic() < end:
            lines = self.screen.look(self.scratch / "current.png")
            if not (self.screen.front or "").startswith(APPLES):
                if "Done" in pressed:
                    return None
                # The app takes up to five seconds to bring it forward, and one of its windows may go
                # before the next one comes.
                missing = missing or time.monotonic()
                if time.monotonic() - missing < 15:
                    time.sleep(1)
                    continue
                # A person sees no way on: the app said that it is there.
                where = "behind" if apples_window() else "gone, or never came"
                self.keep("apples-not-in-front", f"Apple's installer is {where}. In front is {self.screen.front}")
                return f"Apple's installer is {where}, after {', '.join(pressed) or 'nothing'} was pressed in it"
            missing = None
            # Its progress counts down in numbers.
            said = [re.sub(r"[\d.]+", "N", line["text"]) for line in lines]
            if said != before:
                before, lines = said, self.keep("apples-installer", "; ".join(said).replace("|", "/")[:300])
                print("\n".join(f"window: {window}" for window in self.screen.windows), flush=True)
            # The last one: a licence may have the same words above its buttons.
            if found := self.line(lines[::-1], ON):
                button = found["text"].strip()
                if button in pressed or button == "OK":
                    return f"Apple's installer doesn't go on: {' / '.join(said)}"
                pressed.append(button)
                self.note(f"pressed {button} in Apple's window")
                self.press(found, ON)
            time.sleep(3)
        return f"Apple's installer did not end within 40 minutes: {' / '.join(before or [])}"

    def first_agent(self):
        """Install a tool, start the agent, and what the person can do then. Why it ended early, if so."""
        self.core = True
        lines = self.watch("tools", TOOLS, 60, 10)
        install = r"\bInstall$"
        if found := self.line(lines, install):
            self.press(found, install)
            # The step looks by itself for two minutes until Core has seen the tool.
            lines = self.watch("tool-installing", TOOLS, 420, 150, self.usable)
        again = r"\bCheck tools again\b"
        if not self.usable(lines) and (found := self.line(lines, again)):
            self.press(found, again)
            self.keep("check-tools-again", "pressed Check tools again")
            lines = self.watch("tools-checked-again", TOOLS, 420, 150, self.usable)
        if not self.usable(lines):
            return "the tool just installed can't be used"
        lines, why = self.sandbox(lines)
        if why:
            return why
        if not (found := self.line(lines, MAIN)):
            return f"no way to start the agent is to be seen. The screen says: {self.under(lines)}"
        self.press(found, MAIN)
        lines = self.watch("start", f"{START}|{AGENT}|{SIGN_IN}", 240, 45, self.reached)
        if not (why := self.missed(lines)):
            return None
        if self.line(lines, r"^Sign in to .* first\b"):
            # Releases up to 0.5.6 offer this start once the service was restarted for the sandbox. A later
            # one is to have the sign-in's button there at once, and this line is then a fault of its own.
            self.note("SEEN: a start was offered with nobody signed in, and refused")
        # Refused: what the page offers then, with its own button, or its commands.
        lines, held = self.sandbox(lines)
        if held:
            return held
        if found := self.line(lines, r"\bHow to fix it"):
            self.press(found, r"\bHow to fix it")
            time.sleep(2)
            lines = self.keep("how-to-fix-it", "pressed How to fix it")
            commands = [line for line in lines if re.search(r"\bCopy$", line["text"].strip())]
            for line in commands:
                # The first looks for the cause, and may end with an error because it finds one.
                if failed := self.copied(line, r"\bCopy$", go_on=True):
                    return failed
            lines = self.keep("commands-run", f"{len(commands)} commands copied there and run")
        # Also where the start only said that nobody is signed in to the tool.
        again = r"^(Sign in to .*|Try again|Start(?! your\b) \S+|Start a new request)$"
        if not (found := self.line(lines, again)):
            return why
        self.press(found, again)
        return self.missed(self.watch("tried-again", f"{START}|{AGENT}|{SIGN_IN}", 240, 45, self.reached))

    def copied(self, line, pattern, go_on=False):
        """Press what copies a command and run what it left on the clipboard, in a new terminal, as the
        page says. Why the walk ends there, if so: also a command that fails, unless it is to `go_on`."""
        self.screen.clipboard("")
        self.press(line, pattern)
        time.sleep(2)
        self.keep("copied", f"pressed {line['text'].strip()}")
        command = self.screen.clipboard()
        if not command.strip():
            return f"{line['text'].strip()} left nothing on the clipboard"
        # No option: what stops to ask gets a person's yes.
        code = shell(command, self.out / "copied-commands.txt", answer="y\n", terminal=(ME.pw_shell, "-ic"))
        self.note(f"the copied command ended with {code}: copied-commands.txt")
        if code and not go_on:
            return f"the command the page copies ended with {code}: copied-commands.txt"
        return None

    def sandbox(self, lines):
        """Do what the step's button says until it goes on to the start. The step's last lines, and why
        the walk ends there, if so."""
        ran = pressed = None
        for _ in range(12):
            if not (found := self.line(lines, MEND)):
                return lines, None
            button = re.search(MEND, found["text"].strip())[0]
            if button == "Copy the command":
                if ran:
                    return lines, f"its command was run, and the page asks for it again: {self.under(lines)}"
                if why := self.copied(found, MEND):
                    return lines, why
                ran = True
                lines = self.keep("command-run", "the copied command was run")
                if re.search(RESTART, " ".join(line["text"] for line in lines)):
                    # What a person does next, and this machine can't.
                    return lines, f"the page asks to restart the computer: {self.under(lines)}"
                continue
            if button == pressed:
                return lines, f"{button} was pressed twice, and the page asks for it again: {self.under(lines)}"
            pressed = button
            self.press(found, MEND)
            name = button.lower().replace(" ", "-")
            lines = self.watch(name, rf"{MEND}|{MAIN}|Checking|Restarting|sandbox", 180, 12)
        return lines, f"no end of it after twelve presses: {self.under(lines)}"

    def under(self, lines):
        """What the page says from its main button on, but nothing of one that may be a sign-in's."""
        if self.private(lines):
            return "(a page with an address, which is not kept)"
        button = self.line(lines, rf"{MEND}|{MAIN}|^(Start a new request|Try again)$")
        return " / ".join(line["text"] for line in lines if not button or line["y"] >= button["y"])

    def reached(self, lines):
        """Whether the agent's terminal shows, or a sign-in with a page to go to."""
        return bool(self.line(lines, f"{AGENT}|{UNDER_WAY}"))

    def missed(self, lines):
        """Nothing if the agent's terminal or a sign-in shows, else what the screen says instead."""
        if self.reached(lines):
            if self.line(lines, UNDER_WAY):
                self.note("the walk ends here: the sign-in goes on on its own page and needs an account, and the walk has none")
            return None
        if self.line(lines, SIGN_IN + "|" + STUCK[0][0]):
            return next(where for words, where in STUCK if self.line(lines, words))
        return f"neither the agent's terminal nor a sign-in came. The screen says: {self.under(lines)}"

    def now(self):
        """The screen that shows, of those the walk knows, and its words."""
        lines = self.screen.look(self.scratch / "current.png")
        return next((known for known in SCREENS if self.line(lines, known[1])), None), lines

    def wait(self, seconds, left=None):
        """The next screen after `left`; `left` itself once it says it failed; None if neither comes."""
        end = time.monotonic() + seconds
        while True:
            known, lines = self.now()
            if known and (known != left or self.line(lines, FAILED)):
                return known
            if time.monotonic() > end:
                return None
            time.sleep(1)

    def go(self):
        """Where the walk ended, and why it is not the end of the way, if it isn't."""
        time.sleep(3)
        self.keep("opened", "the app was opened")
        known, left = self.wait(120), None
        while known:
            name, _, button, seconds = known
            lines = self.keep(name, f"press {button.strip('^$')}" if button and known != left else "nothing: the walk ends here")
            if known == left:
                return name, "it says that what was pressed failed"
            if not button:
                if MAC and name == LAST:
                    from mac import TOOLS
                    # By its whole path: the one in /usr/bin would open Apple's window where there is none.
                    if shell(f"{TOOLS}/usr/bin/git --version", self.out / "git.txt"):
                        return name, "the app went on without Git: git.txt"
                return name, None if name == LAST else "the walk knows no way on from here"
            found = self.line(lines, button)
            if not found:
                return name, f"no {button} to be seen on it"
            self.press(found, button)
            time.sleep(2)
            self.keep(f"{name}-pressed", "2 seconds later")
            if MAC and name == "tools-missing" and (why := self.apples_tools()):
                return name, why
            known, left = self.wait(seconds, known), known
        where = left[0] if left else "opened"
        self.keep(f"{where}-stays", "nothing the walk knows came after it")
        return where, "no screen the walk knows came after it"


def start(out):
    if MAC:
        from mac import opened
    else:
        from linux import opened
    pair, wrong = versions()
    print(pair, flush=True)
    # Beside OUT, not in it: OUT is uploaded also when the job is ended from outside, and what
    # is on the screen or in the app's log at that moment may be a sign-in's address.
    scratch = out.with_name(f"{out.name}-scratch")
    scratch.mkdir(exist_ok=True)
    walk = Walk(out, scratch, pair)
    if wrong:
        where, why = "the installed pair", wrong
    else:
        if not MAC:
            no_browser(out)
        try:
            with opened(environment(), scratch) as walk.screen:
                where, why = walk.go()
                if where == LAST and not why:
                    why = walk.first_agent()
                    shell(f"{CORE} doctor", out / "doctor.txt", seconds=120)
        except Exception as error:
            traceback.print_exc()
            where, why = "the walk itself", f"{type(error).__name__}: {error}"
    if (log := scratch / "app.txt").exists():
        (out / "app.txt").write_text(re.sub(r"(https?://[^/\s?#]+)\S*", r"\1/...", log.read_text(errors="replace")))
    said = f"Not finished, after {walk.count} steps, at {where}: {why}" if why else "Reached: the agent's own terminal, or a sign-in under way."
    with walk.table.open("a") as table:
        table.write(f"\n{said}\n")
    print(said)
    return 1 if why else 0


if __name__ == "__main__":
    parts = {part.__name__: part for part in (machine, bare, plain, stopped, libraries, start)}
    if len(sys.argv) != 3 or sys.argv[1] not in parts:
        sys.exit(__doc__)
    folder = Path(sys.argv[2]).resolve()
    folder.mkdir(parents=True, exist_ok=True)
    sys.exit(parts[sys.argv[1]](folder))
