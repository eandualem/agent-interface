#!/usr/bin/env python3
"""Open the app over a stand-in for Agent Interface Core that has three videos and a
Document with a video in it, to look at Videos without a profile of one's own:

    python3 scripts/video-stand-in.py APP

APP is "Agent Interface.app", the archive package.py makes with its .sha256 beside it, or
on Linux the program itself. It needs ffmpeg, which makes the clips: test pictures that
show the time, each with a tone of its own.

It stays in front until the app is quit, Ctrl-C or SIGTERM, and then removes all it made.
Home, settings, library, tmux and the service's socket are in one new folder. macOS keeps
some things by an app's identifier in the account's own Library, so there a copy of the
app runs, under an identifier of its own. What was asked for, and on macOS the memory
used, is written into one text file, whose path is printed last.
"""
import argparse
import base64
from contextlib import ExitStack
from datetime import datetime, timedelta, timezone
import hashlib
import http.server
import json
import os
from pathlib import Path
import platform
import plistlib
import pwd
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import parse_qsl, urlsplit

import mac_memory
from linux_smoke import prepare_profile_env, start_unix_server, terminate_processes, wait_for, write_library

MAC = sys.platform == "darwin"
# The longest path of a socket, without the byte that ends it.
SOCKET_PATH = 103 if MAC else 107
PIECE = 256 * 1024
NOW = datetime.now(timezone.utc)
AUTHORS = ("harbour", "mapmaker")
# Name, size, frames and seconds, megabits a second, tone in hertz; title, author, hours ago.
# The last goes into the Document's page.
CLIPS = (
    ("short", "1920x1080", 30, 60, 8, 440, "Test pictures", 0, 2),
    ("long", "1920x1080", 30, 300, 5, 330, "Test pictures, a longer run", 1, 26),
    ("uhd", "3840x2160", 60, 30, 40, 660, "Test pictures in 4K", 0, 24 * 4),
    ("page", "1280x720", 30, 10, 3, 550, "A video in its page", 1, 3),
)


def say(*words):
    print(*words, file=sys.stderr, flush=True)


def hexid(name, width=32):
    return hashlib.sha256(name.encode()).hexdigest()[:width]


def pieces(path, start=0, length=None):
    """`length` bytes of the file from `start`, or all of them, a piece at a time."""
    left = path.stat().st_size - start if length is None else length
    with path.open("rb") as file:
        file.seek(start)
        while left > 0 and (piece := file.read(min(PIECE, left))):
            left -= len(piece)
            yield piece


def digest(path):
    whole = hashlib.sha256()
    for piece in pieces(path):
        whole.update(piece)
    return whole.hexdigest()


# The clips.

def side_by_side(commands):
    started = [subprocess.Popen(command) for command in commands]
    try:
        if any([process.wait() for process in started]):
            raise SystemExit("ffmpeg could not make the clips.")
    finally:
        terminate_processes(*started)


def make_clips(folder, limit):
    """The clips and their stills in `folder`, those that are not there yet."""
    ffmpeg = ["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "error", "-y"]
    made = {}
    for name, size, rate, seconds, mbit, hertz, *_ in CLIPS:
        seconds = min(seconds, limit or seconds)
        if not (folder / f"{name}.mp4").exists():
            made[name] = [
                *ffmpeg, "-f", "lavfi", "-i", f"testsrc2=size={size}:rate={rate}:duration={seconds}",
                "-f", "lavfi", "-i", f"sine=frequency={hertz}:sample_rate=48000:duration={seconds}",
                "-c:v", "libx264", "-preset", "veryfast", "-profile:v", "high", "-pix_fmt", "yuv420p",
                "-b:v", f"{mbit}M", "-maxrate", f"{mbit}M", "-bufsize", f"{mbit * 2}M", "-g", str(rate * 2),
                "-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart", str(folder / f"{name}.part.mp4")]
    if made:
        say("Making the clips. The long ones take a minute or two.")
    side_by_side(made.values())
    for name in made:
        (folder / f"{name}.part.mp4").rename(folder / f"{name}.mp4")
    side_by_side([[*ffmpeg, "-ss", "0.5", "-i", str(folder / f"{name}.mp4"), "-frames:v", "1",
                   "-vf", "scale=1280:-2", str(folder / f"{name}.jpg")]
                  for name, *_ in CLIPS if not (folder / f"{name}.jpg").exists()])


def published(place, name, title, author, hours):
    """What Documents and videos have in common."""
    return dict(id=100 - place, author_id=hexid(AUTHORS[author]), author_name=AUTHORS[author],
                agent_name=AUTHORS[author], title=title, supersedes_id=None, superseded_by=None,
                created_at=(NOW - timedelta(hours=hours)).strftime("%Y-%m-%dT%H:%M:%SZ"))


def video(folder, place, name, *about):
    """The record of a clip, as the service gives it."""
    file, still = folder / f"{name}.mp4", folder / f"{name}.jpg"
    told = json.loads(subprocess.check_output(
        ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height:format=duration",
         "-of", "json", str(file)]))
    return dict(published(place, name, *about), video_id=hexid(name), number=1,
                duration_ms=round(float(told["format"]["duration"]) * 1000), media_type="video/mp4",
                width=told["streams"][0]["width"], height=told["streams"][0]["height"],
                bytes=file.stat().st_size, sha256=digest(file),
                still=dict(media_type="image/jpeg", bytes=still.stat().st_size, sha256=digest(still)))


def document(place, name, html, *about):
    """A Document's record and page."""
    page = html.encode()
    return dict(published(place, name, *about), document_id=hexid(f"document {name}"), content_bytes=len(page),
                content_sha256=hashlib.sha256(page).hexdigest()), html


def documents():
    """One with the first clip as a card, which asks for it by itself some seconds after a press on
    its heading, and two without any video."""
    card = ('<h1 id="start">The heading</h1><p id="state">UNTOUCHED</p>'
            f'<figure data-agent-interface-video="1" data-video="{hexid(CLIPS[0][0])}">'
            "<figcaption>The first of the clips.</figcaption></figure><p>PARAGRAPH</p>"
            "<script>addEventListener('pointerdown', (event) => {"
            "const state = document.getElementById('state');"
            "if (event.target.id !== 'start' || state.textContent !== 'UNTOUCHED') return;"
            "state.textContent = 'COUNTING';"
            "setTimeout(() => { state.textContent = 'ASKED'; window.ipc.postMessage('open:0:x'); }, 9000);"
            "}, true);</script>")
    long = "<h1>Many paragraphs</h1>" + "".join(
        f"<p>{n}. A paragraph to scroll over, with enough words in it to fill more than one line.</p>" for n in range(1, 151))
    table = "<h1>A table</h1><table>" + "".join(
        f"<tr><td>{n}</td><td>{n * n}</td><td>{n ** 3}</td></tr>" for n in range(1, 41)) + "</table>"
    return (document(50, "card", card, "Harbour card", 1, 1), document(51, "long", long, "Meadow paragraphs", 0, 30),
            document(52, "table", table, "Orchard table", 0, 54))


# The service.

class Log:
    """What was asked for and what was used, in the order it happened."""

    def __init__(self, path):
        self.lines, self.requests, self.memory = [], [], []
        self.file = path and path.open("w")
        self.lock = threading.Lock()

    def line(self, text):
        with self.lock:
            self.lines.append(f"{datetime.now().strftime('%H:%M:%S.%f')[:-3]} {text}")
            if self.file:
                print(self.lines[-1], file=self.file, flush=True)

    def request(self, **request):
        self.requests.append(request)
        self.line("{method} {path} {range} {status} {bytes} {took:.1f}ms{end}".format(
            **request, took=(request["ended"] - request["begun"]) * 1000,
            end=" stopped by the app" if request["stopped"] else ""))


def listed(records, query):
    """The page of `records` that `query` asks for, in its order."""
    words = query.get("q", "").casefold().split()
    chosen = [record for record in records if query.get("author_id") in (None, record["author_id"])
              and all(word in record["title"].casefold() for word in words)]
    order = query.get("order", "newest")
    chosen.sort(key=lambda record: record["title"].casefold() if order == "title" else record["created_at"],
                reverse=order == "newest")
    before = query.get("before_id")
    if before:
        chosen = chosen[1 + next((k for k, record in enumerate(chosen) if str(record["id"]) == before), len(chosen)):]
    page = chosen[:int(query.get("limit", 50))]
    more = len(chosen) > len(page)
    return dict(items=page, has_more=more, next_before_id=page[-1]["id"] if more else None)


class Service(http.server.BaseHTTPRequestHandler):
    """Set `folder`, `served`, `videos` (records by clip name), `documents` and `log`."""
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        begun, self.status, self.sent, stopped = time.time(), 0, 0, False
        try:
            self.answer()
        except (BrokenPipeError, ConnectionResetError):
            stopped = self.close_connection = True
        self.log.request(method=self.command, path=self.path, range=self.headers.get("Range", "-"), status=self.status,
                         bytes=self.sent, begun=begun, ended=time.time(), stopped=stopped)

    do_HEAD = do_POST = do_PUT = do_PATCH = do_DELETE = do_GET

    def log_message(self, *_):
        pass

    def reply(self, status, body, kind="application/json", length=None, **headers):
        """Send `body`: bytes, pieces of them that are `length` long, or what becomes JSON."""
        if length is None:
            data = body if isinstance(body, bytes) else json.dumps(body).encode()
            body, length = [data], len(data)
        self.status = status
        self.send_response(status)
        for name, value in {"Content-Type": kind, "Content-Length": length, **headers}.items():
            self.send_header(name.replace("_", "-"), str(value))
        self.end_headers()
        if self.command != "HEAD":
            for piece in body:
                self.wfile.write(piece)
                self.sent += len(piece)

    def refuse(self, status, reason, **headers):
        self.reply(status, dict(detail=dict(code=reason, message=f"The stand-in says: {reason}", reason=reason)), **headers)

    def answer(self):
        address = urlsplit(self.path)
        query, parts = dict(parse_qsl(address.query)), address.path.strip("/").split("/")
        if self.command not in ("GET", "HEAD") or parts[:2] in (["api", "conversations"], ["api", "stream"]):
            self.reply(404, {})
        elif parts == ["health"]:
            self.reply(200, dict(status="ok", version="0.5.2"))
        elif parts == ["api", "profile"]:
            self.reply(200, self.served)
        elif parts[:2] == ["api", "videos"]:
            self.answer_videos(parts[2:], query)
        elif parts[:2] == ["api", "documents"]:
            self.answer_documents(parts[2:])
        else:
            self.reply(200, dict(items=[], has_more=False, next_cursor=None, next_before_id=None))

    def answer_videos(self, parts, query):
        records = list(self.videos.values())
        if not parts:
            return self.reply(200, listed(records, query))
        if parts == ["authors"]:
            authors = {}
            for record in listed(records, {})["items"]:
                authors.setdefault(record["author_id"], record)
            return self.reply(200, dict(total=len(records), items=[
                dict(author_id=id, author_name=record["author_name"], agent_name=record["agent_name"],
                     videos=sum(other["author_id"] == id for other in records), latest_at=record["created_at"])
                for id, record in authors.items()]))
        name, record = next(((name, record) for name, record in self.videos.items() if record["video_id"] == parts[0]),
                            (None, None))
        version = record and ["revisions", str(record["id"])]
        if record and len(parts) == 1:
            self.reply(200, record)
        elif record and parts[1:] == ["revisions"]:
            self.reply(200, listed([record], query))
        elif record and parts[1:] == [*version, "file"]:
            self.send_file(self.folder / f"{name}.mp4", record["media_type"], record["sha256"])
        elif record and parts[1:] == [*version, "still"]:
            self.send_file(self.folder / f"{name}.jpg", record["still"]["media_type"], record["still"]["sha256"])
        else:
            self.refuse(404, "missing")

    def send_file(self, path, kind, sha256):
        size, tag = path.stat().st_size, f'"{sha256}"'
        if self.headers.get("If-Match", tag) != tag:
            return self.refuse(412, "changed")
        same = dict(ETag=tag, Accept_Ranges="bytes")
        # One range; what else the header may hold leaves the answer whole, as HTTP has it.
        asked = self.command == "GET" and re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
        if not asked:
            return self.reply(200, pieces(path), kind, size, **same)
        first, last = int(asked[1]), min(int(asked[2] or size), size - 1)
        if first > last:
            return self.refuse(416, "unsatisfiable", Content_Range=f"bytes */{size}")
        length = last - first + 1
        self.reply(206, pieces(path, first, length), kind, length, Content_Range=f"bytes {first}-{last}/{size}", **same)

    def answer_documents(self, parts):
        if not parts:
            return self.reply(200, dict(items=[record for record, _ in self.documents], has_more=False, next_before_id=None))
        record, html = next((each for each in self.documents if parts[0] in (str(each[0]["id"]), each[0]["document_id"])),
                            (None, None))
        if not record:
            self.refuse(404, "missing")
        elif parts == [str(record["id"])]:
            self.reply(200, dict(record, html=html))
        elif parts == [str(record["id"]), "html"]:
            self.reply(200, html.encode(), "text/html; charset=utf-8")
        elif parts == [record["document_id"], "revisions"]:
            self.reply(200, dict(has_more=False, next_before_id=None, items=[
                dict(revision_id=str(record["id"]), label="rev 1", created_at=record["created_at"],
                     author_id=record["author_id"], author_name=record["author_name"], agent_name=record["agent_name"])]))
        else:
            self.refuse(404, "missing")


# The app.

def layout(profile):
    """Videos; Documents; both beside each other; an empty pane."""
    def tab(n, name, tree):
        focus = tree["first"]["id"] if "first" in tree else tree["id"]
        return dict(id=f"{n:012d}", name=name, focus=focus, tree=tree)

    def pane(n, feed):
        return dict(id=f"{n:012d}", agent=None, view="reports", view_feed=feed)

    beside = dict(id="000000000008", direction="right", ratio=0.5, first=pane(9, "videos"), second=pane(10, "documents"))
    tabs = [tab(2, "Videos", pane(3, "videos")), tab(4, "Documents", pane(5, "documents")), tab(6, "Beside", beside),
            tab(11, "Empty", dict(id="000000000012", agent=None, empty=True))]
    return dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Sample space", profile_id=profile, selected=tabs[0]["id"], tabs=tabs)])


def unpacked(app, folder):
    """The bundle to run: a copy in `folder` of `app`, or what its archive holds. A program
    is its own."""
    if app.name.endswith(".tar.gz"):
        beside = app.with_name(app.name + ".sha256")
        if not beside.is_file():
            raise SystemExit(f"{beside.name} is not beside the archive.")
        if beside.read_text().split()[0] != digest(app):
            raise SystemExit("The archive is not the one its .sha256 names.")
        folder.mkdir()
        subprocess.run(["tar", "-xzf", str(app), "-C", str(folder)], check=True)
        return next(folder.iterdir())
    if app.is_dir():
        return Path(shutil.copytree(app, folder / app.name, symlinks=True))
    if not app.is_file():
        raise SystemExit(f"There is no app at {app}.")
    return app.resolve()


def renamed(bundle):
    """Give the bundle an identifier of its own and return that."""
    file = bundle / "Contents/Info.plist"
    about = plistlib.loads(file.read_bytes())
    about["CFBundleIdentifier"] += ".videocheck"
    file.write_bytes(plistlib.dumps(about))
    subprocess.run(["codesign", "--force", "--sign", "-", str(bundle)], check=True, capture_output=True)
    return about["CFBundleIdentifier"]


def account_home():
    """The home macOS uses, whatever HOME says."""
    return Path(pwd.getpwuid(os.getuid()).pw_dir)


def forget(identifier):
    """Remove what macOS kept for `identifier`, which only the copy has. Returns the names."""
    # The preferences' own process would write them again.
    subprocess.run(["defaults", "delete", identifier], capture_output=True)
    home = account_home()
    caches, temporary = (Path(subprocess.check_output(["getconf", f"DARWIN_USER_{name}_DIR"], text=True).strip())
                         for name in ("CACHE", "TEMP"))
    kept = [home / "Library" / place / (identifier + ending) for place, ending in (
        ("Preferences", ".plist"), ("Caches", ""), ("WebKit", ""), ("HTTPStorages", ""),
        ("HTTPStorages", ".binarycookies"), ("Saved Application State", ".savedState"))]
    kept += [caches / identifier] + [folder / f"com.apple.WebKit.{kind}+{identifier}"
                                     for folder in (caches, temporary) for kind in mac_memory.KINDS]
    removed = []
    for path in kept:
        if path.is_dir():
            shutil.rmtree(path)
        elif path.exists():
            path.unlink()
        else:
            continue
        removed.append(str(path).replace(str(home), "~", 1))
    return removed


def end_shells(tmux, env):
    """End the tmux servers whose sockets are in this run's own folder."""
    for socket in [path for path in tmux.rglob("*") if path.is_socket()]:
        subprocess.run(["tmux", "-S", str(socket), "kill-server"], env=env, capture_output=True)


# What is told at the end.

def openings(log, videos):
    """Each time a video's file was opened: when, which, and the ranges read then."""
    titles = {record["video_id"]: record["title"] for record in videos.values()}
    found = []
    for request in sorted(log.requests, key=lambda request: request["begun"]):
        parts = request["path"].split("/")
        if parts[-1] != "file":
            continue
        if request["method"] == "HEAD":
            found.append(dict(at=request["begun"], title=titles.get(parts[3], parts[3]), path=request["path"], ranges=[]))
        elif found and found[-1]["path"] == request["path"]:
            found[-1]["ranges"].append(request)
    return found


def memory_table(log, opened):
    """The memory before the first video, while each plays and after it closed. A video is
    closed when the process of its page has ended; the service hears nothing of it."""
    def row(name, sample):
        if not sample:
            return f"{name:<44}" + "        -" * 5
        sums = [sum(size for kind, size in sample[1].values() if kind == wanted) for wanted in ("app", *mac_memory.KINDS)]
        return f"{name:<44}" + "".join(f"{size / 2**20:9.0f}" for size in [*sums, sum(sums)])

    def last(samples):
        return samples[-1] if samples else None

    rows = [f"{'MiB':<44}{'app':>9}{'content':>9}{'GPU':>9}{'network':>9}{'all':>9}",
            row("before the first video",
                last([sample for sample in log.memory if not opened or sample[0] < opened[0]["at"]]))]
    for place, opening in enumerate(opened):
        until = opened[place + 1]["at"] if place + 1 < len(opened) else float("inf")
        before = last([sample for sample in log.memory if sample[0] < opening["at"]])
        during = [sample for sample in log.memory if opening["at"] <= sample[0] < until]
        own, closed = set(), None
        for at, used in during:
            if own - set(used):
                closed = at
                break
            own |= {pid for pid, (kind, _) in used.items() if kind == "WebContent" and pid not in (before or (0, {}))[1]}
        open_ = [sample for sample in during if not closed or sample[0] < closed]
        rows.append(row(f"{opening['title']}: most while open",
                        max(open_, key=lambda sample: sum(size for _, size in sample[1].values()), default=None)))
        for after in (10, 60):
            rows.append(row(f"  {after} s after closing", next(
                (sample for sample in during if closed and sample[0] >= closed + after), None)))
    return rows


def machine():
    if not MAC:
        return f"{platform.system()} {platform.release()}"
    chip = subprocess.check_output(["sysctl", "-n", "machdep.cpu.brand_string"], text=True).strip()
    return f"macOS {platform.mac_ver()[0]}, {chip}"


def result(facts, log, videos, watch):
    opened = openings(log, videos)
    lines = [f"Videos over the stand-in, {NOW.strftime('%Y-%m-%d %H:%M')} UTC", *facts, "", "VIDEOS OPENED"]
    for opening in opened:
        ranges = opening["ranges"]
        lines.append(f"{datetime.fromtimestamp(opening['at']).strftime('%H:%M:%S')} {opening['title']}: " + (
            f"first range answered after {(ranges[0]['ended'] - opening['at']) * 1000:.0f} ms, the last after "
            f"{ranges[-1]['ended'] - opening['at']:.1f} s; {len(ranges)} ranges, "
            f"{sum(request['bytes'] for request in ranges) / 2**20:.1f} MiB" if ranges else "no range was asked for"))
    if watch:
        lines += ["", "MEMORY, as Activity Monitor counts it", *memory_table(log, opened)]
        if not watch.told:
            lines.append("macOS did not say whose WebKit's processes are: all that came after the app's start count.")
    return "\n".join([*lines, "", "EVERYTHING ASKED FOR", *log.lines]) + "\n"


def on_signals(handler):
    for each in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(each, handler)


def stop(*_):
    # What is undone from here on is not to be interrupted.
    on_signals(signal.SIG_IGN)
    raise SystemExit(0)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("app", nargs="?", type=Path, metavar="APP")
    parser.add_argument("--serve-only", action="store_true", help="open no app: print the socket, the environment and the records as JSON, and wait")
    parser.add_argument("--clips", type=Path, metavar="DIR", help="take the clips there, and make there those that are missing")
    parser.add_argument("--seconds", type=int, metavar="N", help="make no clip longer than this")
    parser.add_argument("--log", type=Path, metavar="FILE", help="write each request there as it is answered")
    parser.add_argument("--result", type=Path, metavar="FILE", help="write the result there, not into this folder")
    parser.add_argument("--app-log", action="store_true", help="on macOS, where the app logs into the account's own home whatever HOME says: let it, and add that to the result")
    args = parser.parse_args()
    if bool(args.app) == args.serve_only:
        parser.error("name the app, or say --serve-only")
    if not shutil.which("ffmpeg") or not shutil.which("ffprobe"):
        raise SystemExit("ffmpeg is not installed; it makes the clips.")
    on_signals(stop)

    log = Log(args.log)
    facts = [machine()]
    # What is made is undone in turn, the last first, also when a step here fails.
    with ExitStack() as undo:
        def tell():
            """Write the result, once an app ran and all else is undone."""
            if watching:
                report.write_text(result(facts, log, records, watch))
                say(f"The result: {report}")

        watching = False
        report = args.result or Path.cwd() / f"video-check-{NOW.strftime('%Y%m%d-%H%M%S')}.txt"
        undo.callback(tell)
        # A short name: a socket's path has little room, and macOS' own folder is long.
        root = Path(tempfile.mkdtemp(prefix="v-", dir="/tmp")).resolve()

        def remove():
            shutil.rmtree(root)
            facts.append(f"Removed: {root}, with all this run made" + (" and the copy of the app." if MAC else "."))

        undo.callback(remove)
        say(f"Everything is in {root}. To end it from elsewhere: kill {os.getpid()}")
        longest = root / f"tmux/agent-interface-{os.getuid()}" / ("0" * 32 + "-terminals.sock")
        if len(str(longest)) > SOCKET_PATH:
            raise SystemExit(f"{longest} has {len(str(longest))} bytes; a socket's path may have {SOCKET_PATH} here.")
        folder = args.clips or root / "clips"
        folder.mkdir(parents=True, exist_ok=True)
        make_clips(folder, args.seconds)
        records = {clip[0]: video(folder, place, clip[0], *clip[6:]) for place, clip in enumerate(CLIPS[:-1])}

        # The app writes its log on macOS where the person's own app has its log.
        quiet = MAC and not args.app_log
        env, served, socket = prepare_profile_env(root, settings_prefix='logging = "off"\n' if quiet else "")
        (root / "temporary").mkdir()
        env.update(TMPDIR=str(root / "temporary"), XDG_CACHE_HOME=str(root / "cache"))
        Service.folder, Service.served, Service.videos, Service.log = folder, served, records, log
        Service.documents = documents()
        server = start_unix_server(socket, Service)
        undo.callback(server.server_close)
        undo.callback(server.shutdown)
        if args.serve_only:
            print(json.dumps(dict(
                pid=os.getpid(), socket=str(socket), document=Service.documents[0][0],
                environment={name: value for name, value in env.items() if os.environ.get(name) != value},
                videos=[dict(record, file=str(folder / f"{name}.mp4")) for name, record in records.items()])), flush=True)
            while True:
                signal.pause()

        library = write_library(root, layout(served["profile_id"]))
        bundle = unpacked(args.app, root / "app")
        program, identifier, watch = bundle, None, None
        if bundle.is_dir():
            program = bundle / ("Contents/MacOS" if MAC else "bin") / "agent-interface-desktop"
            build = bundle / ("Contents/Resources" if MAC else ".") / "BUILD.json"
            facts.append(f"The app of {json.loads(build.read_text())['source']}")
        if MAC:
            identifier, watch = renamed(bundle), mac_memory.Watch()

        app = subprocess.Popen([str(program), "--data-dir", str(library)], cwd=root, env=env)
        ended = threading.Event()

        def follow():
            """Look at the memory each second, and log it every fifth."""
            while not ended.wait(1):
                log.memory.append((time.time(), watch.sample(app.pid)))
                if len(log.memory) % 5 == 0:
                    log.line("memory " + ", ".join(
                        f"{kind} {size / 2**20:.0f} MiB" for kind, size in log.memory[-1][1].values()))

        def finish():
            on_signals(signal.SIG_IGN)
            ended.set()
            code = app.poll()
            terminate_processes(app)
            facts.append("The app was ended from here." if code is None else f"The app ended by itself, with code {code}.")
            end_shells(root / "tmux", env)
            if args.app_log or not MAC:
                logs = account_home() / "Library/Logs/Agent Interface" if MAC else root / "state/agent-interface/logs"
                for file in sorted(logs.glob("*")):
                    log.lines += ["", f"THE APP'S LOG, {file.name}", *file.read_text(errors="replace").splitlines()]
            if identifier:
                # WebKit's processes end after the app, and could write until then.
                try:
                    wait_for(watch.ended, "the end of WebKit's processes", 15)
                except AssertionError:
                    facts.append("WebKit's processes had not ended 15 s after the app.")
                facts.append(f"Removed, kept by macOS for {identifier}: " + (", ".join(forget(identifier)) or "nothing was there"))

        watching = True
        undo.callback(finish)
        # Whoever ends the app or this script at that word finds all of it undone.
        say(f"The app runs as {app.pid}. Quit it when you are done.")
        if watch:
            threading.Thread(target=follow, daemon=True).start()
        app.wait()


if __name__ == "__main__":
    main()
