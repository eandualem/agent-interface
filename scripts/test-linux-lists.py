#!/usr/bin/env python3
"""Draw the Documents and Sheets lists in a disposable Xvfb desktop.

Serves a fixture provider with documents and workbooks, some pinned, one
archived, some read, and checks each list state by its words: pinned cards,
the table with its filters, the archived view, the empty states, Undo after
archiving a document, the question before archiving a sheet, and the bar, the
content and the footer on one column in a wide window. Screenshots
stay under target/linux-desktop-smoke/lists for comparing with the design boards.

Run under xvfb-run + dbus-run-session as a normal user, on a screen wider
than 2100. Uses no live provider, real home, credentials or tmux server.
"""
import csv
import hashlib
import http.server
import io
import json
import struct
import subprocess
import tempfile
import time
import zlib

from linux_smoke import (
    ROOT,
    WIDE,
    one_column,
    pane_wide,
    prepare_output,
    prepare_profile_env,
    run_command,
    send_json,
    start_unix_server,
    wait_for as wait_until,
    write_library,
)

# Under the desktop check's folder, which CI keeps when a check fails.
OUTPUT = prepare_output(ROOT / "target/linux-desktop-smoke/lists", clear_pngs=True)
NOW = time.time()


def stamp(ago):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(NOW - ago))


def wait_for(check, label):
    return wait_until(check, label, seconds=40)


def uid(n):
    return f"{n:032x}"


DOCUMENTS = [
    # (revision, title, agent, seconds ago, corrected)
    (11, "How the app is put together", "agent-interface", 3 * 86400, True),
    (12, "File drop what both sides agreed", "agent-backbone", 4 * 3600, True),
    (13, "How reviews run here", "reviewer", 21 * 86400, False),
    (14, "Sandboxing who is inside and why", "agent-backbone", 6 * 3600, False),
    (15, "Third review of the settings fix", "agent-interface", 86400, False),
    (16, "What the first release review found", "agent-interface", 2 * 86400, True),
    (17, "An interrupted install", "agent-interface", 5 * 86400, False),
    (18, "Agents in the panel and the new pane", "agent-interface", 9 * 86400, True),
    (19, "First review of the settings fix", "agent-interface", 8 * 86400, False),
]
PINNED_DOCUMENTS = {11, 12, 13, 14}
ARCHIVED_DOCUMENTS = {19}
READ_DOCUMENTS = {11, 13, 17, 18, 19}


# What every fixture document holds, for the ones the check opens: a word
# large enough to read in the picture on a card.
PAGE = ("<!doctype html><html><body>"
        "<h1 style=\"margin:40px;font:700 150px sans-serif\">PICTURED</h1></body></html>")


def png(width, height, rgb):
    """A plain picture of one colour."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = (b"\x00" + bytes(rgb) * width) * height
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def document(row):
    number, title, agent, ago, corrected = row
    return dict(id=number, document_id=uid(0x600 + number), author_id="a" * 32, author_name=agent,
                agent_name=agent, title=title, created_at=stamp(ago), content_bytes=len(PAGE.encode()),
                content_sha256=hashlib.sha256(PAGE.encode()).hexdigest(),
                supersedes_id=number - 10 if corrected else None, superseded_by=None)


SHEETS = [
    # (n, title, agent, tabs, rows, seconds ago)
    (1, "Review rounds every change", "reviewer", ["Rounds", "Reviewers", "Outcomes"], 412, 1200),
    (2, "Release follow-ups", "agent-interface", ["Open", "Closed"], 23, 3600),
    (3, "Build sizes by checkout", "agent-interface", ["Today", "History", "Limits"], 164, 86400),
    (4, "Walk-through checklist results", "reviewer", ["This weekend"], 11, 7200),
    (5, "Upload route accepted and refused", "agent-backbone", ["Cases"], 36, 18000),
    (6, "Dependencies and their licences", "agent-interface", ["Dependencies"], 87, 3 * 86400),
    (7, "Spike three ways to draw a pane", "agent-interface", ["Results"], 19, 120 * 86400),
]
PINNED_SHEETS = {1, 2, 3}
ARCHIVED_SHEETS = {7}
READ_SHEETS = {3, 6, 7}


def sheet(row):
    n, title, agent, tabs, rows, ago = row
    return {
        "sheet_id": uid(0x100 + n), "title": title, "author_id": uid(2), "author_name": agent,
        "agent_name": agent, "revision_id": uid(0x200 + n), "current_revision_id": uid(0x200 + n),
        "parent_revision_id": None, "created_at": stamp(ago + 60), "updated_at": stamp(ago),
        "editor_kind": "agent", "editor_id": None, "editor_name": agent,
        "calculation_engine": "ironcalc", "calculation_version": "0.9.1",
        "tabs": [{"tab_id": uid(0x300 + n * 10 + i), "name": name, "row_count": rows if i == 0 else 4,
                  "column_count": 4, "view": {"header_row_id": None, "sort": [], "filters": []}}
                 for i, name in enumerate(tabs)],
        "content_sha256": "0" * 64,
    }


def grid(n):
    sheet_id, revision, tab = uid(0x100 + n), uid(0x200 + n), uid(0x300 + n * 10)
    lines = [["Change", "Round", "Reviewer", "Result"], ["Settings fix", "3", "alex", "1 finding"],
             ["Upload route", "2", "sam", "clean"], ["Six follow-ups", "2", "alex", "clean"]]
    rows = [{"row_id": uid(0x400 + i), "index": i + 1} for i in range(4)]
    columns = [{"column_id": uid(0x500 + j), "index": j + 1} for j in range(4)]
    cells = [{"row_id": rows[i]["row_id"], "column_id": columns[j]["column_id"], "input": None,
              "value": {"kind": "text", "value": text}, "display": text}
             for i, line in enumerate(lines) for j, text in enumerate(line)]
    return {"sheet_id": sheet_id, "revision_id": revision, "tab_id": tab, "order": "view",
            "total_rows": 40, "total_columns": 4, "rows": rows, "columns": columns,
            "next_row_offset": 4, "cells": cells}


with tempfile.TemporaryDirectory(prefix="lists-smoke-") as directory:
    root = __import__("pathlib").Path(directory)
    env, served, socket_path = prepare_profile_env(root, include_xdg_cache=False)
    machine = served["machine"]["id"]
    origin = "bound:" + json.dumps([served["profile_id"], machine, machine], separators=(",", ":"))
    documents = [document(row) for row in DOCUMENTS]
    sheets = [sheet(row) for row in SHEETS]
    config = root / "config/agent-interface"
    (config / "pins.json").write_text(json.dumps({
        "documents": {f"{origin}|{d['document_id']}": d for d in documents if d["id"] in PINNED_DOCUMENTS},
        "sheets": [f"{origin}|{uid(0x100 + n)}" for n in sorted(PINNED_SHEETS)],
    }))
    (config / "archive.json").write_text(json.dumps({
        "documents": [f"{origin}|{uid(0x600 + n)}" for n in sorted(ARCHIVED_DOCUMENTS)],
        "sheets": [f"{origin}|{uid(0x100 + n)}" for n in sorted(ARCHIVED_SHEETS)],
    }))
    # One pinned document was pictured at an earlier revision.
    (config / "pictures").mkdir()
    (config / "pictures/earlier-1.png").write_bytes(png(600, 360, (58, 64, 78)))
    (config / "pictures.json").write_text(json.dumps({"documents": {
        f"{origin}|{uid(0x600 + 12)}": dict(sha256="f" * 64, file="earlier-1.png", at=1),
    }}))
    seen = []
    for d in documents:
        if d["id"] in READ_DOCUMENTS:
            seen += [f"{origin}|document|{d['id']}", f"{origin}|document-thing|{d['document_id']}"]
        elif d["supersedes_id"]:
            # An earlier revision was read: this one is "updated".
            seen.append(f"{origin}|document-thing|{d['document_id']}")
    for n in READ_SHEETS:
        seen += [f"{origin}|sheet|{uid(0x200 + n)}", f"{origin}|sheet-thing|{uid(0x100 + n)}"]
    (config / "seen.json").write_text(json.dumps({"keys": seen}))
    requests = []

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            path = self.path.split("?", 1)[0]
            status = 200
            if path == "/health":
                body = dict(status="ok", version="0.2.0")
            elif path == "/api/profile":
                body = served
            elif path == "/api/documents":
                body = dict(items=documents, has_more=False, next_before_id=None)
            elif path.startswith("/api/documents/") and path.endswith("/revisions"):
                body = dict(has_more=False, next_before_id=None, items=[
                    dict(revision_id=str(d["id"]), label=f"rev {d['id']}", created_at=d["created_at"],
                         author_id=d["author_id"], author_name=d["author_name"], agent_name=d["agent_name"])
                    for d in documents if d["document_id"] == path.split("/")[3]])
            elif path.startswith("/api/documents/"):
                body = dict(next(d for d in documents if str(d["id"]) == path.split("/")[3]), html=PAGE)
            elif path == "/api/sheets":
                body = dict(items=sheets, next_cursor=None)
            elif path.startswith("/api/sheets/") and "/range" in path:
                n = int(path.split("/")[3], 16) - 0x100
                body = grid(n)
            elif path.startswith("/api/conversations"):
                status, body = 404, {}
            else:
                body = dict(items=[], has_more=False, next_cursor=None)
            send_json(self, status, body)

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)
    leaf = dict(id="000000000003", agent=None, view="reports")
    model = dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002", tabs=[
            dict(id="000000000002", name="Fixture tab", focus=leaf["id"], tree=leaf)])])
    library = write_library(root, model)

    def command(*args, check=True):
        return run_command(env, *args, check=check, ocr_timeout=15)

    app = wm = window = None
    checks = []
    with (OUTPUT / "app.txt").open("w") as app_log, (OUTPUT / "wm.txt").open("w") as wm_log:
        try:
            wm = subprocess.Popen(["xfwm4", "--compositor=on", "--sm-client-disable"],
                                  env=env, stdout=wm_log, stderr=subprocess.STDOUT)
            wait_for(lambda: "_GTK_FRAME_EXTENTS" in command("xprop", "-root", "_NET_SUPPORTED"), "window manager")
            app = subprocess.Popen([str(ROOT / "target/debug/agent-interface"), "--data-dir", str(library)],
                                   env=env, stdout=app_log, stderr=subprocess.STDOUT)
            window = wait_for(lambda: command("xdotool", "search", "--onlyvisible", "--pid", str(app.pid), check=False),
                              "app window").splitlines()[0]
            command("xdotool", "windowactivate", "--sync", window)
            command("xdotool", "windowsize", "--sync", window, "1440", "1000")

            def words():
                assert app.poll() is None, "application exited"
                command("import", "-window", window, str(OUTPUT / "current.png"))
                tsv = command("tesseract", str(OUTPUT / "current.png"), "stdout", "--psm", "11", "tsv")
                return list(csv.DictReader(io.StringIO(tsv), delimiter="\t"))

            def text():
                return " ".join((w.get("text") or "").strip() for w in words())

            def find(word, last=False):
                # OCR can join the archive count to its word: "1archived".
                found = [w for w in words()
                         if (text := (w.get("text") or "").strip().rstrip(".,:;")) == word
                         or (word == "archived" and text.endswith(word))]
                found.sort(key=lambda w: (int(w["top"]), int(w["left"])))
                return (found[-1] if last else found[0]) if found else None

            def at(word, last=False):
                found = wait_for(lambda: find(word, last), word)
                return int(found["left"]) + int(found["width"]) // 2, int(found["top"]) + int(found["height"]) // 2, found

            def move(x, y):
                command("xdotool", "mousemove", "--window", window, str(x), str(y))

            def click(word, last=False):
                x, y, _ = at(word, last)
                move(x, y)
                command("xdotool", "click", "1")

            def shows(phrase, label):
                wait_for(lambda: phrase in text(), label)
                checks.append(label)

            def shot(name):
                time.sleep(0.4)
                command("import", "-window", window, str(OUTPUT / f"{name}.png"))

            click("Documents")
            shows("kept at the top until you unpin them", "Documents: pinned cards")
            shows("Not opened yet", "Documents: card never opened")
            # The note on a picture is small type on the picture: read that
            # spot of the card enlarged, above the card's title.
            def note():
                _, _, title = at("File")
                place = f"340x40+{int(title['left']) - 14}+{int(title['top']) - 60}"
                command("convert", str(OUTPUT / "current.png"), "-crop", place, "+repage",
                        "-resize", "300%", str(OUTPUT / "note.png"))
                return command("tesseract", str(OUTPUT / "note.png"), "stdout", "--psm", "7")

            wait_for(lambda: "version you last opened" in note(),
                     "Documents: a card whose picture is of an earlier version")
            checks.append("Documents: a card whose picture is of an earlier version")
            shows("the latest version of each, newest first", "Documents: table count line")
            shows("New or updated", "Documents: toolbar filters")
            shows("archived", "Documents: archived count")
            shows("Never corrected", "Documents: row quiet line")
            shows("Ctrl-Z", "Documents: the footer names this platform's undo key")
            move(10, 10)
            shot("documents")
            # Wider than the views" column, the bar, the content and the footer
            # still start and end on the same two edges.
            def resize(width):
                command("xdotool", "windowsize", "--sync", window, str(width), "1000")
                time.sleep(0.6)

            one_column(words, lambda: resize(WIDE), ["Documents", "Pinned", "sessions"], ["CHANGED", "themselves"])
            checks.append("Wide: the bar, the content and the footer share one column")
            shot("documents-wide")
            resize(1440)
            # An opened document fills the pane, so the bar and the toolbar
            # over it run from edge to edge at any width.
            click("interrupted")
            shows("More from", "Documents: an opened document's toolbar")
            pane_wide(words, lambda: resize(WIDE), ["Waiting", "interrupted"], ["More"])
            checks.append("Wide: the bar and the toolbar over an opened document start on the pane's edge")
            shot("document-open-wide")
            resize(1440)
            click("Documents", last=True)
            shows("kept at the top until you unpin them", "Documents: back from an opened document")
            # A pinned document opened once has a picture of its page on its
            # card. The page is closed by then, so the word is the picture's.
            click("Sandboxing")
            shows("More from", "Documents: a pinned document opened")
            pinned = f"{origin}|{next(d for d in documents if d['id'] == 14)['document_id']}"

            def pictured():
                listed = config / "pictures.json"
                kept = json.loads(listed.read_text())["documents"].get(pinned) if listed.is_file() else None
                return kept and (config / "pictures" / kept["file"]).read_bytes().startswith(b"\x89PNG")

            wait_for(pictured, "a picture of the opened page is kept")
            assert (config / "pictures/earlier-1.png").is_file(), "another document's picture was removed"
            click("Documents", last=True)
            shows("kept at the top until you unpin them", "Documents: back from the pinned document")
            shows("PICTURED", "Documents: the opened document's picture is on its card")
            wait_for(lambda: "Not opened yet" not in text(), "the card's picture replaces its note")
            shot("documents-picture")
            # Hovering a card shows its pin and archive.
            x, y, _ = at("reviews")
            move(x, y)
            shot("documents-card-hover")
            click("archived")
            shows("Archived by you", "Documents: archived view")
            shows("Restore", "Documents: Restore")
            shot("documents-archived")
            click("Restore")
            shows("Nothing is archived", "Documents: empty archive")
            shot("documents-archive-empty")
            click("archived")
            wait_for(lambda: "Archived by you" not in text(), "back to the list")
            # Slash puts the keys in the search.
            move(10, 10)
            command("xdotool", "key", "--clearmodifiers", "slash")
            command("xdotool", "type", "--clearmodifiers", "zzzz")
            shows("No document matches", "Documents: nothing matches")
            shot("documents-no-match")
            command("xdotool", "key", "--clearmodifiers", "ctrl+a", "BackSpace")
            # Archive a row from its hover actions: Undo is offered.
            x, y, row = at("interrupted")
            move(x, y)
            _, _, toolbar = at("archived")
            right = int(toolbar["left"]) + int(toolbar["width"]) + 20
            move(right - 22, y)
            command("xdotool", "click", "1")
            shows("Undo", "Documents: Undo after archiving")
            shot("documents-undo")
            click("Undo")
            wait_for(lambda: "Undo" not in text(), "Undo restores")
            checks.append("Documents: Undo restores")
            # A header sorts.
            click("DOCUMENT")
            # A to Z: "Agents in the panel…" now leads "Third review…".
            wait_for(lambda: (a := find("Agents")) and (b := find("Third"))
                     and int(a["top"]) < int(b["top"]), "sorted by title")
            checks.append("Documents: sorted by title")
            shot("documents-sorted")

            click("Sheets")
            shows("kept at the top until you unpin them", "Sheets: pinned cards")
            shows("Reviewers", "Sheets: tabs drawn on a card")
            shows("Settings fix", "Sheets: first rows on a card")
            shows("newest writing first", "Sheets: table count line")
            shows("LAST WRITTEN", "Sheets: columns")
            move(10, 10)
            shot("sheets")
            x, y, _ = at("licences")
            move(x, y)
            _, _, toolbar = at("archived")
            right = int(toolbar["left"]) + int(toolbar["width"]) + 20
            move(right - 22, y)
            command("xdotool", "click", "1")
            shows("It leaves this list", "Sheets: archive asks first")
            shot("sheets-question")
            # Escape closes the question and archives nothing.
            command("xdotool", "key", "Escape")
            wait_for(lambda: "It leaves this list" not in text(), "question closed")
            shows("Dependencies", "Sheets: Escape archives nothing")
            click("archived")
            shows("every row is kept", "Sheets: archived view")
            shot("sheets-archived")
            command("xdotool", "key", "--clearmodifiers", "ctrl+shift+q")
            assert app.wait(timeout=15) == 0, "application quit failed"
            (OUTPUT / "result.json").write_text(json.dumps(dict(checks=checks), indent=2))
            print("Linux lists smoke passed")
        finally:
            (OUTPUT / "requests.json").write_text(json.dumps(requests, indent=2))
            if app and app.poll() is None and window:
                try:
                    command("import", "-window", window, str(OUTPUT / "current.png"))
                except subprocess.SubprocessError:
                    pass
            if app and app.poll() is None:
                app.terminate()
                app.wait(timeout=15)
            if wm and wm.poll() is None:
                wm.terminate()
                wm.wait(timeout=15)
            server.shutdown()
            server.server_close()
