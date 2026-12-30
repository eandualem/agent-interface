#!/usr/bin/env python3
"""Shoot a document's and a sheet's chat under Xvfb, against a fake Core.

Usage: xvfb-run -a -s "-screen 0 1710x1076x24" dbus-run-session \
         python3 writing.py ROOT OUT - [THEME] [WIDTH HEIGHT]

ROOT is a checkout with a built target/debug/agent-interface-desktop; OUT
receives the PNGs, each run's app log and every request the app made. THEME is
"dark" (default), "light" or a bundled theme's id; WIDTH HEIGHT default to
1710 1076.

Everything (HOME, XDG, tmux, the Core provider) is private to this run; the
provider is a fake served on a unix socket and all sample data is invented.
The app is launched four times, each on its own layout:

  A  one Documents pane: 00 list, 09 document, 10 chat (+10b Show more),
     11 long draft, 13 narrow window (+13b scrolled up), 12 empty chat,
     20/21 Responses list + open answer, 22/23 Notes with its footer,
     24/25 Decisions with a long note being typed
  B  one Sheets pane: 15 list and sheet, 16 sheet chat (from Core's stored
     sheet conversation) + 16a cell chosen + 16b sent question with anchor
  C  a split tab, the document and its chat in the lower right pane:
     13c beside other panes (+13d scrolled up)
  D  a vertical split with a document pane at about a third of the window's
     height and a long draft entered: 11b field cap case

Some launches run only when they are named, as `share` is: the reader's Share
menu while a document goes to one of two connected profiles. `decisions` is a
decision with pictures: shown, large, gone, failed, never answered, not drawable.

A click target OCR cannot find usually prints "missing X" and the run moves on.
The `themes` run requires both theme changes to be saved.
"""
import hashlib
import http.server
import json
import sqlite3
import struct
import sys
import tempfile
import time
import zlib
from datetime import datetime, timedelta, timezone
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
ROOT, OUT = Path(sys.argv[1]), Path(sys.argv[2])
THEME = (sys.argv[4] if len(sys.argv) > 4 and sys.argv[4].strip() else "dark").strip().lower()
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
if len(sys.argv) > 3 and sys.argv[3] not in ("-", "all"):
    OUT = OUT / sys.argv[3]  # One launch on its own, in a folder of its own.
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()
from linux_smoke import prepare_profile_env, send_json, start_unix_server  # noqa: E402
from window import READINGS, Window, open_window, window_manager  # noqa: E402

# --- Time: day dividers need entries on earlier local days. ---------------

NOW = datetime.now().astimezone()
MIDNIGHT = NOW.replace(hour=0, minute=0, second=0, microsecond=0)


def iso(moment):
    return moment.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def on_day(days_ago, hour, minute):
    """A local time `days_ago` days before today."""
    return iso(MIDNIGHT - timedelta(days=days_ago) + timedelta(hours=hour, minutes=minute))


def ago(minutes):
    return iso(NOW - timedelta(minutes=minutes))


def uid(label):
    """A stable 32-hex identity for an invented thing."""
    return hashlib.md5(label.encode()).hexdigest()


# --- Who is who. -----------------------------------------------------------

DOCS_AGENT = dict(agent_id=uid("agent docs-agent"), name="docs-agent")
SHEET_AGENT = dict(agent_id=uid("agent release-agent"), name="release-agent")
RESEARCH_AGENT = dict(agent_id=uid("agent research-agent"), name="research-agent")
OWNER = dict(type="owner", agent_id=None, name="owner")


def agent_author(agent):
    return dict(type="agent", **agent)


# --- A picture for the first message: four boxes, the second one marked. ---

def png(width, height, pixel):
    rows = b"".join(b"\x00" + bytes(v for x in range(width) for v in pixel(x, y)) for y in range(height))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))


def sketch(x, y):
    for k in range(4):
        left = 24 + k * 114
        if left <= x < left + 90 and 105 <= y < 195:
            edge = x in (left, left + 1, left + 88, left + 89) or y in (105, 106, 193, 194)
            if k == 1:
                return (214, 120, 40) if edge else (252, 232, 208)
            return (120, 120, 120) if edge else (255, 255, 255)
        if left + 94 <= x < left + 110 and 149 <= y < 152 and k < 3:
            return (120, 120, 120)
    return (244, 241, 234)


PICTURE = png(480, 300, sketch)
PICTURE_ID = "att-path-sketch"

# --- Documents. --------------------------------------------------------------

DOC1, DOC2, DOC3 = (
    uid("document sandboxed tools"),
    uid("document january homepage"),
    uid("document menu overlay verification"),
)
DOC1_TITLE = "How sandboxed agents use the tools their owner has signed into"
DOC2_TITLE = "January homepage: two directions"
DOC3_TITLE = "Menu overlay verification"
MENUS_MODE = len(sys.argv) > 3 and sys.argv[3] == "menus"
SHARE_MODE = len(sys.argv) > 3 and sys.argv[3] == "share"
THEMES_MODE = len(sys.argv) > 3 and sys.argv[3] == "themes"
DECISIONS_MODE = len(sys.argv) > 3 and sys.argv[3] == "decisions"
STYLE = """<style>
body { font: 16px/1.6 sans-serif; max-width: 760px; margin: 40px auto; padding: 0 24px; }
h1 { font-size: 34px; line-height: 1.2; } h2 { margin-top: 40px; }
.path { display: flex; gap: 12px; padding: 16px; border-radius: 10px; background: rgba(127,127,127,.12); }
.box { flex: 1; padding: 10px 12px; border-radius: 8px; border: 1px solid rgba(127,127,127,.35); }
.box b { display: block; } .box span { font-size: 13px; opacity: .7; }
.you { border-color: #d6782a; background: rgba(214,120,42,.14); }
table { border-collapse: collapse; width: 100%; } td, th { text-align: left; padding: 8px; border-bottom: 1px solid rgba(127,127,127,.3); }
code { font-family: monospace; }
</style>"""


def doc1_html(revision):
    boxes = ('<div class="path">' + "".join(
        f'<div class="box{" you" if who == "You" else ""}"><b>{who}</b><span>{what}</span></div>'
        for who, what in (("The agent", "one exact command"), ("You", "once, or always"),
                          ("Core", "runs it as you"), ("The agent", "gets the output"))) + "</div>")
    path = boxes if revision >= 2 else "<ul><li>The agent asks</li><li>You answer</li><li>Core runs it</li></ul>"
    refused = ("<p>A request is refused before it reaches you when allowing it would hand over more than one command.</p>"
               if revision >= 3 else "<p>A request is refused when it looks unsafe.</p>")
    goes = ("<p>A grant belongs to one agent. It ends when the agent is removed, and a new agent with the same "
            "name does not inherit it.</p>" if revision >= 3 else
            "<p>Grants stay with the agent\u2019s name until you remove them.</p>")
    return f"""<!doctype html><html><head><meta charset="utf-8">{STYLE}</head><body>
<h1>{DOC1_TITLE}</h1>
<p>An agent in a sandbox cannot see your sign-ins, and it should not. It can still get work done with them: it asks
for one exact command, you allow it, and Core runs it on the agent\u2019s behalf.</p>
<h2>The path of one request</h2>
<p>Nothing about your account enters the sandbox. The agent names the program, its arguments and the folder. You see
exactly that, and nothing runs until you answer.</p>
{path}
<h2>What you see</h2>
<p>The request appears on the agent\u2019s own card and under Decisions. It shows the command as it will run, never a
description of it.</p>
<ul><li><b>Once</b> runs this command one time.</li>
<li><b>Always</b> keeps the same command for this agent until you take it back in Access.</li>
<li><b>Decline</b> tells the agent why, in your words if you add them.</li></ul>
<h2>What is refused</h2>
{refused}
<table><tr><th>Asked for</th><th>Why it is refused</th></tr>
<tr><td>A shell</td><td><code>sh -c</code> would carry any other command inside it</td></tr>
<tr><td>A pattern</td><td><code>git *</code> is a set of commands, not one</td></tr>
<tr><td>A path outside the project</td><td>The sandbox\u2019s own boundary still holds</td></tr>
<tr><td>Your password or a key</td><td>Core never reads one out, to anyone</td></tr></table>
<h2>How a grant ends</h2>
<p>Access lists every command an agent may run. Removing one holds from the next request; a command that is
already running finishes.</p>
<h2>When the agent goes</h2>
{goes}
</body></html>"""


DOC2_HTML = f"""<!doctype html><html><head><meta charset="utf-8">{STYLE}</head><body>
<h1>{DOC2_TITLE}</h1>
<p>One leads with the product at work, the other with a sentence.</p>
<h2>A. The window first</h2><p>A large picture of the window with three agents at work, and one line under it.</p>
<h2>B. The sentence first</h2><p>Every agent you run, in one window. The picture follows below the fold.</p>
</body></html>"""

MENU_SECTIONS = [
    "Alpha", "Beacon", "Canyon", "Delta", "Ember", "Fjord",
    "Glacier", "Harbor", "Indigo", "Juniper", "Kestrel", "Lagoon",
    "Meadow", "Nimbus", "Orchard", "Pebble", "Quartz", "Lantern",
    "Summit", "Timber", "Umbra", "Valley", "Willow", "Zenith",
]


def doc3_html(revision):
    sections = "".join(
        f"<h2>Section {i:02d} {name}</h2>"
        f"<p>Paragraph for {name} (revision {revision}). Long enough to scroll past the first heading "
        "and keep distinct landmarks visible while bar menus open, scroll, and close over the page.</p>"
        "<p>Second paragraph for spacing so choosing a later heading visibly jumps the viewport.</p>"
        for i, name in enumerate(MENU_SECTIONS, start=1)
    )
    return f"""<!doctype html><html><head><meta charset="utf-8"><style>
body {{ font: 16px/1.6 sans-serif; background: #ffffff; color: #111827; margin: 0; padding: 24px 36px 80px; }}
h1 {{ font-size: 30px; margin: 0 0 16px; }}
h2 {{ margin: 36px 0 8px; font-size: 20px; }}
p {{ max-width: 560px; margin: 8px 0; }}
.opposite-band {{
  position: fixed; right: 10px; top: 16px; width: 380px; height: 460px;
  background: #000000; color: #ffffff; padding: 16px; border-radius: 10px;
  box-sizing: border-box; pointer-events: none; z-index: 0;
}}
main {{ position: relative; z-index: 1; }}
#counter {{
  position: fixed; left: 20px; bottom: 20px; z-index: 2;
  background: #000000; color: #ffffff; padding: 6px 12px; border-radius: 6px;
  font: 600 14px/1.2 monospace;
}}
</style></head><body>
<div class="opposite-band"><b>Opposite lightness</b><p>Menu lower corners land over this filled block in both dark and light themes.</p></div>
<div id="counter">tick 1</div>
<main>
<h1>{DOC3_TITLE}</h1>
<p>Opening lead above the first section heading. Scroll below this before opening the bar menus.</p>
{sections}
</main>
<script>
let n = 1;
const el = document.getElementById('counter');
setInterval(() => {{ n += 1; el.textContent = 'tick ' + n; }}, 1000);
</script>
</body></html>"""


def page_html(title, style):
    """A page as agents write them, with its own colours."""
    cards = "".join(f"<div class=card><b>{n}</b><p>{w}</p></div>" for n, w in (("12", "Open"), ("4", "In review"), ("31", "Closed")))
    return f"""<!doctype html><html><head><meta charset="utf-8"><style>
body {{ font: 16px/1.6 sans-serif; margin: 0; }} .cards {{ display: flex; gap: 12px; }} .card {{ flex: 1; padding: 12px; }}
{style}</style></head><body><main><h1>{title}</h1><p>What is open, what waits and what is done, in one place.</p>
<div class=cards>{cards}</div>{"".join(f"<h2>Part {n}</h2><p>What this part holds, in a sentence or two of plain text.</p>" for n in range(1, 9))}
</main></body></html>"""


REVISIONS = {}  # revision id -> (document id, title, html, created_at)
for rev, when in ((1, on_day(4, 16, 10)), (2, on_day(3, 20, 30)), (3, ago(24))):
    REVISIONS[rev] = (DOC1, DOC1_TITLE, doc1_html(rev), when)
REVISIONS[4] = (DOC2, DOC2_TITLE, DOC2_HTML, on_day(1, 9, 40))
for rev, when in ((5, on_day(3, 11, 15)), (6, on_day(1, 14, 20)), (7, ago(12))):
    REVISIONS[rev] = (DOC3, DOC3_TITLE, doc3_html(rev), when)


if THEMES_MODE:
    # One takes the reader's page colour, one draws a white sheet over a grey page,
    # one lays white paper with grey text over a dark page that names no text colour.
    for rev, style in ((4, "body { background: var(--ai-background, #fff); color: var(--ai-text, #1b2b34); }"
                           " .card { background: var(--ai-surface, #f2f6f9); }"),
                       (3, "body { background: #f1f5f9; color: #0f172a; } main { background: #ffffff; padding: 24px; }"
                           " .card { background: #f8fafc; border: 1px solid #e2e8f0; }"),
                       (7, "body { background: #1e293b; } main { background: #ffffff; margin: 24px; padding: 24px; }"
                           " h1, h2 { color: #0f172a; } p, b { color: #334155; } .card { border: 1px solid #e2e8f0; }")):
        document, title, _, created = REVISIONS[rev]
        REVISIONS[rev] = (document, title, page_html(title, style), created)


def doc_metadata(rev):
    document, title, html, created = REVISIONS[rev]
    agent = RESEARCH_AGENT if document == DOC2 else DOCS_AGENT
    earlier = [r for r in REVISIONS if REVISIONS[r][0] == document and r < rev]
    later = [r for r in REVISIONS if REVISIONS[r][0] == document and r > rev]
    return dict(id=rev, document_id=document, author_id=agent["agent_id"], author_name=agent["name"],
                agent_name=agent["name"], title=title, created_at=created, content_bytes=len(html.encode()),
                content_sha256=hashlib.sha256(html.encode()).hexdigest(),
                supersedes_id=max(earlier) if earlier else None, superseded_by=min(later) if later else None,
                summary="Who decides what an agent may run, and how you take it back." if document == DOC1
                else "Two ways the January home page could open.")


def latest(document):
    return max(r for r in REVISIONS if REVISIONS[r][0] == document)


def revision_items(document, before=None, limit=50):
    revs = sorted((r for r in REVISIONS if REVISIONS[r][0] == document and (before is None or r < before)), reverse=True)
    items = [dict(revision_id=str(r), label=f"rev {r}", created_at=REVISIONS[r][3],
                  author_id=doc_metadata(r)["author_id"], author_name=doc_metadata(r)["author_name"],
                  agent_name=doc_metadata(r)["agent_name"]) for r in revs[:limit]]
    return dict(items=items, has_more=len(revs) > limit, next_before_id=int(items[-1]["revision_id"]) if len(revs) > limit else None)


# --- Conversations, in Core's shape (crates/roster/src/conversations.rs). ---

LONG = ("So I read it on the phone and I may have missed something, but the part I do not get is who decides what "
        "counts as safe. If that is a list you keep, then it is going to be wrong by next week, and I am the one who "
        "finds out. I would much rather it only ever allows one exact command, and refuses everything that could "
        "carry another one inside it. And please do not write looks unsafe anywhere, because that tells me nothing. "
        "If it says no, I want to see why it said no, in the same place, in words I can use. The other thing is the "
        "table. If there are only two cases then I do not think we need a table, but if there are more, then show me "
        "all of them.")
ANSWER = ("You are right about the list, and it is gone. **The rule is about size now, not about safety:** a request "
          "is refused when allowing it would hand over more than one command.\n\n"
          "That covers four cases, so the table stays and shows all of them:\n\n"
          "- a shell, because `sh -c` carries anything\n- a pattern, because `git *` is many commands\n"
          "- a path outside the project\n- your password or a key\n\n"
          "On your second question: it did, and it should not. A grant now belongs to the agent itself and ends with "
          "it. A new agent with the same name starts with nothing.")


def owner_message(id, at, text, anchor=None, attachments=(), recipient=DOCS_AGENT):
    return dict(id=id, kind="message", created_at=at, author=OWNER, text=text, anchor=anchor,
                recipient=recipient, delivery="delivered", attachments=list(attachments))


def agent_message(id, at, text, agent=DOCS_AGENT, in_reply_to=None, revision=None):
    return dict(id=id, kind="message", created_at=at, author=agent_author(agent), text=text, anchor=None,
                in_reply_to=in_reply_to, resulting_revision_id=revision)


def revision_event(id, at, rev, agent=DOCS_AGENT, changed=(), label=None):
    return dict(id=id, kind="revision", created_at=at, author=agent_author(agent), anchor=None,
                revision=dict(revision_id=str(rev), label=label or f"rev {rev}", changed=list(changed)))


DOC1_ENTRIES = [
    owner_message(1, on_day(3, 19, 58), "This is the picture I had in my head for the path. Four boxes, and I am the "
                  "second one. Can you draw it like that instead of the list?",
                  anchor=dict(revision_id="1", label="rev #1"),
                  attachments=[dict(attachment_id=PICTURE_ID, media_type="image/png", bytes=len(PICTURE))]),
    revision_event(2, on_day(3, 20, 30), 2),
    agent_message(3, on_day(3, 20, 35), "Yes. It is under the first heading now, with your box marked, because it is "
                  "the only place where anything waits.\n\nI kept the sentence above it. Without it the picture does "
                  "not say that nothing about your account goes in.", in_reply_to=1, revision="2"),
    owner_message(4, on_day(1, 20, 51), LONG, anchor=dict(revision_id="2", label="rev #2")),
    owner_message(5, on_day(1, 21, 14), "If I remove an agent and make a new one with the same name, does it get the "
                  "old grants?", anchor=dict(revision_id="2", label="\u201cGrants stay with the agent\u2019s name until "
                                                             "you remove them.\u201d")),
    revision_event(6, ago(24), 3),
    agent_message(7, ago(22), ANSWER, in_reply_to=4, revision="3"),
]

SHEET = uid("sheet release verification")
SHEET_REV = uid("sheet release verification rev 7")
TAB = uid("sheet tab issues")
COLUMNS = ["#", "Issue", "Area", "Fix", "Retest", "Note"]
ROWS = [COLUMNS] + [
    [1, "Pinned page shows an older picture", "Documents", "Done", "Passed", "Corrects itself when opened"],
    [2, "Chat loses its draft after a restart", "Chat", "Done", "Passed", ""],
    [3, "Sheet export drops the last column", "Sheets", "Done", "Passed", ""],
    [4, "Status row folds too early", "Window", "Open", "", "Only below 900 pixels"],
    [5, "Resume picks the wrong account", "Usage", "Done", "Passed", ""],
    [6, "Notes list flickers on first open", "Notes", "Open", "", "Cosmetic, after the release"],
    [7, "Team view sorts offline agents first", "Team", "Done", "Passed", ""],
    [8, "Copy keeps a trailing space", "Chat", "Done", "Passed", ""],
    [9, "Decision count lags by one", "Decisions", "Done", "Passed", ""],
    [10, "Long titles overlap the clock", "Documents", "Done", "Retest", "Run again on the small screen"],
]
ROW_IDS = [uid(f"row {i}") for i in range(len(ROWS))]
COLUMN_IDS = [uid(f"column {name}") for name in COLUMNS]

SHEET_ENTRIES = [
    owner_message(1, ago(60 * 3), "Is the picture of a pinned page worth holding the release for?", recipient=SHEET_AGENT,
                  anchor=dict(revision_id=SHEET_REV, label="Issues, row 1",
                              sheet=dict(tab_id=TAB, row_ids=[ROW_IDS[1]], column_ids=[COLUMN_IDS[1]]))),
    agent_message(2, ago(60 * 3 - 11), "No. It corrects itself when the page is opened. I left it open with that note.",
                  agent=SHEET_AGENT, in_reply_to=1),
    owner_message(3, ago(60 * 3 - 13), "Good. Then close what you can tonight, and for the ones that stay open I want "
                  "one line each that says why they do not matter for the release.", recipient=SHEET_AGENT),
    revision_event(4, ago(40), SHEET_REV, agent=SHEET_AGENT, changed=[
        dict(label="Issues, row 1", sheet=dict(tab_id=TAB, row_ids=[ROW_IDS[1]], column_ids=COLUMN_IDS[3:6])),
        dict(label="Issues, row 10", sheet=dict(tab_id=TAB, row_ids=[ROW_IDS[10]], column_ids=[COLUMN_IDS[4]]))],
        label="rev 7"),
    agent_message(5, ago(38), "Two are closed, and both were run again on the machine where they were found. Two stay "
                  "open, and each has its line in Note.", agent=SHEET_AGENT, in_reply_to=3, revision=SHEET_REV),
]

CONVERSATIONS = {
    ("document", DOC1): dict(agent=DOCS_AGENT, title=DOC1_TITLE, latest="3", read_through=5, entries=DOC1_ENTRIES),
    ("document", DOC2): dict(agent=RESEARCH_AGENT, title=DOC2_TITLE, latest="4", read_through=None, entries=[]),
    ("document", DOC3): dict(agent=DOCS_AGENT, title=DOC3_TITLE, latest="7", read_through=None, entries=[]),
    ("sheet", SHEET): dict(agent=SHEET_AGENT, title="Release verification", latest=SHEET_REV, read_through=3,
                           entries=SHEET_ENTRIES),
}


def conversation_page(kind, id, query):
    c = CONVERSATIONS[(kind, id)]
    entries = c["entries"]
    if "entries" in query:
        wanted = {int(x) for x in query["entries"][0].split(",") if x.isdigit()}
        entries = [e for e in entries if e["id"] in wanted]
    elif "before" in query:
        entries = []
    read = c["read_through"] or 0
    responsible = dict(c["agent"], status="active")
    return dict(kind=kind, artifact_id=id, title=c["title"], latest_revision_id=c["latest"], responsible=responsible,
                participants=[dict(responsible, responsible=True)],
                total=sum(e["kind"] == "message" for e in c["entries"]),
                unread=sum(e["id"] > read and e["author"]["type"] != "owner" for e in c["entries"]),
                read_through=c["read_through"], entries=entries, older=None, newer=None)


# --- The sheet (crates/roster/src/sheets/model.rs). -------------------------

def typed(value):
    if value == "":
        return None, dict(kind="blank", value=None)
    kind = "number" if isinstance(value, (int, float)) else "text"
    return dict(kind=kind, value=value), dict(kind=kind, value=value)


SHEET_RECORD = dict(
    sheet_id=SHEET, title="Release verification, 21 December", description="What was checked before the build ships.",
    author_id=SHEET_AGENT["agent_id"], author_name=SHEET_AGENT["name"], agent_name=SHEET_AGENT["name"],
    current_revision_id=SHEET_REV, revision_id=SHEET_REV, parent_revision_id=None,
    created_at=on_day(2, 10, 0), updated_at=ago(40), editor_kind="agent", editor_id=SHEET_AGENT["agent_id"],
    editor_name=SHEET_AGENT["name"], calculation_engine="formulas", calculation_version="1",
    tabs=[dict(tab_id=TAB, name="Issues", row_count=len(ROWS), column_count=len(COLUMNS),
               view=dict(header_row_id=ROW_IDS[0], sort=[], filters=[]))],
    content_sha256=hashlib.sha256(json.dumps(ROWS).encode()).hexdigest())


def grid(query):
    order = query.get("order", ["view"])[0]
    ro, rl = int(query.get("row_offset", ["0"])[0]), int(query.get("row_limit", ["50"])[0])
    co, cl = int(query.get("column_offset", ["0"])[0]), int(query.get("column_limit", ["26"])[0])
    rows = list(range(len(ROWS)))[ro:ro + rl]
    cols = list(range(len(COLUMNS)))[co:co + cl]
    cells = []
    for r in rows:
        for c in cols:
            value = ROWS[r][c]
            if value == "":
                continue
            given, result = typed(value)
            cells.append(dict(row_id=ROW_IDS[r], column_id=COLUMN_IDS[c], input=given, value=result,
                              display=str(value), number_format=None))
    after = ro + len(rows)
    return dict(sheet_id=SHEET, revision_id=query.get("revision_id", [SHEET_REV])[0], tab_id=TAB, order=order,
                total_rows=len(ROWS), total_columns=len(COLUMNS),
                rows=[dict(row_id=ROW_IDS[r], index=r + 1) for r in rows],
                columns=[dict(column_id=COLUMN_IDS[c], index=c + 1) for c in cols],
                cells=cells, next_row_offset=after if after < len(ROWS) else None)


# --- Decisions (crates/roster/src/views/decisions.rs). -----------------------

def decision_agent(agent):
    return dict(author_id=agent["agent_id"], author_name=agent["name"], agent_name=agent["name"])


DECISIONS = [
    dict(
        decision_id=uid("decision download-install-line"),
        revision=1,
        state="open",
        asked_by=decision_agent(DOCS_AGENT),
        concerns=decision_agent(DOCS_AGENT),
        deliver_to=[decision_agent(DOCS_AGENT)],
        priority="normal",
        about="January homepage",
        asked_at=ago(45),
        revised_at=None,
        question="Which install line should the download page lead with?",
        outline="Homebrew updates itself; the install script works on Linux too. Leading with one makes the first "
                "screen faster to read.",
        options=[
            dict(option_id="homebrew", label="Lead with Homebrew, keep the script below", recommended=True),
            dict(option_id="script", label="Lead with the install script on both platforms", recommended=False),
        ],
        note_accepted=True,
        details=[],
        holds_up=[],
        context=[
            dict(kind="document", document_id=DOC1, title=DOC1_TITLE, state="found"),
        ],
        work=[],
        answer=None,
        timeline=[dict(at=ago(45), kind="posted")],
        supersedes_id=None,
        superseded_by=None,
    ),
]


def marked(x, y):
    """The sketch at 1280 by 720, a red bar at its left edge and a blue one at its right: cut, it shows."""
    if x < 24 or x >= 1256:
        return (200, 40, 40) if x < 24 else (40, 80, 200)
    return sketch(x * 480 // 1280, y * 300 // 720)


# The pictures of a decision, by the ID of each: what the provider answers for
# it, its bytes or a refusal. One is never answered.
SHOTS = {uid("shot wide"): png(1280, 720, marked) if DECISIONS_MODE else PICTURE,
         uid("shot small"): PICTURE,
         uid("shot gone"): 404,
         uid("shot failed"): 503,
         uid("shot slow"): None}


def shot_block(name, text, media_type="image/png", **more):
    return dict(kind="image", document_id=DOC1, revision_id=latest(DOC1), media_id=uid(f"shot {name}"),
                media_type=media_type, bytes=48213, text=text, **more)


STILL = png(640, 360, lambda x, y: sketch(x * 480 // 640, y * 300 // 360))


def video_block(name, title, text, still, state="found", width=1920, height=1080, **more):
    return dict(kind="video", **more, video_id=uid(f"video {name}"), revision_id=57, title=title, state=state,
                duration_ms=42000, width=width, height=height, text=text,
                still=still and dict(media_type="image/png", bytes=len(still), sha256=hashlib.sha256(still).hexdigest()))


if DECISIONS_MODE:
    DECISIONS[0]["context"].append(
        dict(kind="video", video_id=uid("video start"), title="A first start with Homebrew", state="found"))
    DECISIONS[0]["details"] = [
        dict(kind="paragraph", text="Both first screens are built. This is the page with Homebrew first."),
        shot_block("wide", "The four steps on a wide window, the second one marked"),
        shot_block("small", "The same on a small one"),
        video_block("start", "A first start with Homebrew", "From the download page to an open agent", STILL),
        video_block("phone", "The page on a phone", "Without a still, standing", None, width=1080, height=1920),
        video_block("old", "The page in December", "No longer there", None, state="missing"),
        shot_block("gone", "The page as it was in December"),
        shot_block("failed", "The page on Linux"),
        shot_block("slow", "The page on a slow line"),
        shot_block("avif", "The page as a print", media_type="image/avif"),
        # These stand on the option they name.
        shot_block("wide", "Homebrew first, the script under it", option_id="homebrew", width=1280, height=720),
        shot_block("small", "The script first", option_id="script", width=480, height=300),
        video_block("start", "A first start with the script", "The same start from the script", STILL,
                    option_id="script"),
    ]

DECISION_NOTE = [
    "Lead with Homebrew on macOS, but put the curl install line right below it without hiding it behind another toggle.",
    "For Linux readers, keep the tarball and script side by side under the same heading so nobody has to scroll past "
    "macOS instructions to find how to install on Ubuntu and Fedora Linux.",
    "Also keep the checksum command on one line below the download links, and note clearly that Homebrew updates "
    "itself while the script needs to be re-run for upgrades.",
]


# --- Responses and Notes. ----------------------------------------------------

def response(id, agent, minutes, question, answer, action):
    return dict(id=id, author_name=agent["name"], author_id=agent["agent_id"], agent_name=agent["name"],
                created_at=ago(minutes), conversation_id=id, superseded_by=None,
                response=dict(question=question, answer=answer, action=action))


RESPONSES = [
    response(12, DOCS_AGENT, 35, "Which install line should the page lead with?",
             "Both ways to install work today: Homebrew and the install script. The page now opens with two boxes of "
             "equal weight, and that is what makes it slow to read.\n\nIt should lead with one and keep the other a "
             "line below. Homebrew updates itself, so I would lead with it.", "Choose the line the page leads with."),
    response(11, SHEET_AGENT, 300, "Is the picture of a pinned page worth holding the release for?",
             "No. It corrects itself when the page is opened, and nothing is lost in the meantime.",
             "Nothing to do; it stays open with a note."),
]
# Two profiles to share with (crates/roster/src/profiles/peers.rs).
PEERS = dict(local_id="v1:" + uid("profile") * 2, invitations=[], pending_reviews=0, connections=[
    dict(connection=dict(peer_id="v1:" + uid(f"profile {name}") * 2, generation=uid(f"connection {name}")),
         display_name=name, state="connected", gates=dict(incoming="auto", outgoing="auto"))
    for name in ("Canyon", "Meadow")])
NOTES = dict(next=4, notes=[
    dict(id=3, title="Questions for the January build", body="Which install line leads?\n\nDoes the sheet export keep "
         "every column now?\n\nAsk docs-agent for one sentence that says what a grant is.", edited=int(time.time()) - 300),
    dict(id=2, title="Release checklist", body="Run every retest on the small screen.\n\nClose what can be closed.",
         edited=int(time.time()) - 7200, sent="release-agent"),
    dict(id=1, title="", body="A note without a name takes its first line", edited=int(time.time()) - 86400)])

DRAFT = [
    "OK so I read the whole page again and the picture is right now, that is exactly the path. Two things.",
    "The first one is the word grant. I know what it means because I asked for it, but somebody who opens this for "
    "the first time has never seen it, and it is in the title of a section. Can you say what it is once, early, in "
    "one sentence, before you use it anywhere else?",
    "The second one is what happens when I am not there. I am asleep, the agent asks for a command, and it waits. "
    "Does it wait forever? Does it tell anybody? I think it should wait for a while, then go on with something else, "
    "and I should see in the morning that it asked.",
    "If that is already how it works then just write it down, and if it is not then do not write it, tell me here first.",
]
# Makes the draft longer than a short pane; no other paragraph ends in its words.
LAST_THOUGHT = (
    "One more, and it is small. The table is good on the big screen, but on the small one the second column is so thin "
    "that every word stands on its own line. Can it be one list there, with the reason under each name?")


def library_at(directory, model):
    """layouts.db holding `model`, as linux_smoke.write_library writes it, in `directory`."""
    directory.mkdir()
    with sqlite3.connect(directory / "layouts.db") as db:
        db.execute("CREATE TABLE terminal_layout (id INTEGER PRIMARY KEY, value TEXT)")
        db.execute("INSERT INTO terminal_layout VALUES (1, ?)", (json.dumps(model),))
    return directory


with tempfile.TemporaryDirectory(prefix="ai-writing-") as d:
    root = Path(d)
    env, served, socket_path = prepare_profile_env(
        root,
        settings_prefix=f"theme = {json.dumps(THEME)}\n[status_row]\noff = []\n",
    )
    (root / "config/agent-interface/notes.json").write_text(json.dumps(NOTES))
    requests = []
    posted_messages = []

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            url = urlsplit(self.path)
            path, query = url.path, parse_qs(url.query)
            parts = path.strip("/").split("/")
            status, body = 200, dict(items=[], has_more=False, next_cursor=None, next_before=None,
                                     next_before_id=None, older=None, requests=[], runs=[], browsers=[],
                                     sign_ins=[], total=0)
            if path == "/health":
                body = dict(status="ok", version="0.5.9")
            elif path == "/api/profile":
                body = served
            elif path == "/api/agents":
                machine = dict(id=served["machine"]["id"], name="linux-build-1")
                items = [dict(name=a["name"], registration_id=a["agent_id"], runtime="claude", model="fable-5.2",
                              role="main", state="idle", online=True, machine=machine)
                         for a in (DOCS_AGENT, SHEET_AGENT, RESEARCH_AGENT)]
                body = dict(items=items, agents=items)
            elif path == "/api/documents":
                if "before_id" in query:
                    items = []
                elif MENUS_MODE or THEMES_MODE:
                    items = [doc_metadata(latest(DOC3)), doc_metadata(latest(DOC2)), doc_metadata(latest(DOC1))]
                else:
                    items = [doc_metadata(latest(DOC2)), doc_metadata(latest(DOC1))]
                body = dict(items=items, has_more=False, next_before_id=None)
            elif len(parts) == 4 and parts[:2] == ["api", "documents"] and parts[2].isdigit() and parts[3] == "manifest":
                rev = int(parts[2])
                if rev in REVISIONS:
                    body = dict(
                        record=dict(doc_metadata(rev), assets_count=0, assets_bytes=0),
                        media=[],
                        assets=[],
                        next_after=None,
                    )
                else:
                    status, body = 404, dict(detail=dict(code="not_found"))
            elif len(parts) == 4 and parts[:2] == ["api", "documents"] and parts[2].isdigit() and parts[3] == "html":
                rev = int(parts[2])
                if rev in REVISIONS:
                    raw = REVISIONS[rev][2].encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "text/html; charset=utf-8")
                    self.send_header("ETag", f'"{hashlib.sha256(raw).hexdigest()}"')
                    self.send_header("Content-Length", str(len(raw)))
                    self.end_headers()
                    self.wfile.write(raw)
                    return
                status, body = 404, dict(detail=dict(code="not_found"))
            elif len(parts) == 3 and parts[:2] == ["api", "documents"] and parts[2].isdigit():
                rev = int(parts[2])
                if rev in REVISIONS:
                    body = dict(doc_metadata(rev), html=REVISIONS[rev][2])
                else:
                    status, body = 404, dict(detail=dict(code="not_found"))
            elif len(parts) == 4 and parts[:2] == ["api", "documents"] and parts[3] == "revisions":
                before = int(query["before"][0]) if "before" in query else None
                body = revision_items(parts[2], before, int(query.get("limit", ["50"])[0]))
            elif len(parts) == 4 and parts[:2] == ["api", "conversations"] and (parts[2], parts[3]) in CONVERSATIONS:
                body = conversation_page(parts[2], parts[3], query)
            elif len(parts) == 6 and parts[:2] == ["api", "conversations"] and parts[4] == "attachments":
                if parts[5] == PICTURE_ID:
                    self.send_response(200)
                    self.send_header("Content-Type", "image/png")
                    self.send_header("Content-Length", str(len(PICTURE)))
                    self.end_headers()
                    self.wfile.write(PICTURE)
                    return
                status, body = 404, dict(detail=dict(code="not_found"))
            elif len(parts) == 5 and parts[:2] == ["api", "documents"] and parts[3] == "media" and parts[4] in SHOTS:
                answer = SHOTS[parts[4]]
                if answer is None:
                    time.sleep(3600)  # The run ends before; its thread goes with it.
                    return
                if isinstance(answer, bytes):
                    self.send_response(200)
                    self.send_header("Content-Type", "image/png")
                    self.send_header("Content-Length", str(len(answer)))
                    self.end_headers()
                    self.wfile.write(answer)
                    return
                status, body = answer, dict(detail=dict(reason="missing" if answer == 404 else "offline"))
            elif path == f"/api/videos/{uid('video start')}/revisions/57/still":
                self.send_response(200)
                self.send_header("Content-Type", "image/png")
                self.send_header("ETag", f'"{hashlib.sha256(STILL).hexdigest()}"')
                self.send_header("Content-Length", str(len(STILL)))
                self.end_headers()
                self.wfile.write(STILL)
                return
            elif path.startswith("/api/conversations"):
                status, body = 404, dict(detail=dict(code="not_found"))
            elif path == "/api/sheets":
                body = dict(items=[SHEET_RECORD], next_cursor=None)
            elif path == f"/api/sheets/{SHEET}":
                body = SHEET_RECORD
            elif path == f"/api/sheets/{SHEET}/revisions":
                body = dict(items=[SHEET_RECORD], next_cursor=None)
            elif path == f"/api/sheets/{SHEET}/tabs/{TAB}/range":
                body = grid(query)
            elif path == "/api/decisions":
                items = [] if query.get("state") == ["closed"] else DECISIONS
                body = dict(items=items, older=None)
            elif path == "/api/responses":
                limit = int(query.get("limit", ["50"])[0])
                items = [] if "before_id" in query else RESPONSES[:limit]
                body = dict(items=items, has_more=False, next_before_id=None)
            elif len(parts) == 3 and parts[:2] == ["api", "responses"]:
                found = [r for r in RESPONSES if str(r["id"]) == parts[2]]
                status, body = (200, found[0]) if found else (404, dict(detail=dict(code="not_found")))
            elif path == "/api/peer-connections" and SHARE_MODE:
                body = PEERS
            elif path == "/api/stream" and SHARE_MODE and "peer.connections.changed" in query.get("kinds", [""])[0]:
                # The app reads the connections only while this stream is open.
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.write(b'event: hello\ndata: {"cursor": "1"}\n\n')
                for _ in self.rfile:  # Until the app closes it.
                    pass
                return
            elif path == "/api/stream":
                status, body = 404, {}
            send_json(self, status, body)

        def do_POST(self):
            requests.append("POST " + self.path)
            raw = self.rfile.read(int(self.headers.get("Content-Length") or 0))
            try:
                sent = json.loads(raw or b"{}")
            except ValueError:
                sent = {}
            parts = urlsplit(self.path).path.strip("/").split("/")
            key = tuple(parts[2:4]) if len(parts) >= 4 and parts[:2] == ["api", "conversations"] else None
            if key in CONVERSATIONS and parts[4:] == ["read"]:
                # Echo the marker but keep the stored one, so the New line
                # shows each time a panel opens.
                c = CONVERSATIONS[key]
                through = int(sent.get("read_through") or 0)
                send_json(self, 200, dict(read_through=through, total=sum(e["kind"] == "message" for e in c["entries"]),
                                          unread=sum(e["id"] > through and e["author"]["type"] != "owner" for e in c["entries"])))
            elif key in CONVERSATIONS and parts[4:] == ["messages"]:
                c = CONVERSATIONS[key]
                posted_messages.append((urlsplit(self.path).path, sent))
                entry = owner_message(max([e["id"] for e in c["entries"]] + [0]) + 1, iso(datetime.now().astimezone()),
                                      sent.get("text", ""), anchor=sent.get("anchor"), recipient=c["agent"])
                c["entries"].append(entry)
                send_json(self, 201, dict(result="accepted", entry=entry))
            elif parts[:2] == ["api", "peer-connections"] and parts[3:] == ["shares"]:
                # Longer than the app waits: it is drawn while it is sent.
                time.sleep(20)
                send_json(self, 503, {})
            else:
                send_json(self, 404, {})

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)

    def leaf(id, feed):
        return dict(id=id, agent=None, view="reports", view_feed=feed)

    def layout(tree, focus):
        return dict(version=2, focus=False, selected="000000000001", workspaces=[
            dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002",
                 tabs=[dict(id="000000000002", name="Writing", focus=focus, tree=tree)])])

    class UI(Window):
        """The app over one library; `start` is its first request, so an
        earlier run's reads never stand in for its own."""

        start = 0

        def find_phrase(self, first, second, **part):
            """`first` followed on its line by `second`, such as Show more."""
            words = self.words(**part)
            for a in words:
                for b in words:
                    if (self.matches(a, first) and self.matches(b, second) and abs(b["top"] - a["top"]) < 8
                            and 0 < b["left"] - (a["left"] + a["width"]) < 30):
                        return a
            return None

        def type(self, text, min_x=None):
            """Type `text` and wait until it is drawn, right of `min_x`: the middle, where a chat is."""
            min_x = self.size[0] // 2 if min_x is None else min_x
            self.command("xdotool", "type", "--delay", "4", text)
            self.still()
            # Its last two words have to be readable together: the last one
            # alone may stand earlier in the text, before the rest is drawn.
            before, last = (word.strip(".,:;?!") for word in text.split()[-2:])
            if not self.poll(lambda: self.reads(before, last, min_x=min_x), 90):
                print("missing the end of the typed text:", before, last)

        def reads(self, first, second, **part):
            """Whether `second` follows `first`, on its line or at the start of the next."""
            for reading in READINGS:
                words = self.words(**part, reading=reading)
                for a in (word for word in words if self.matches(word, first)):
                    for b in (word for word in words if self.matches(word, second)):
                        down, right = b["top"] - a["top"], b["left"] - (a["left"] + a["width"])
                        if (abs(down) < 8 and 0 < right < 30) or (8 <= down < 40 and b["left"] < a["left"]):
                            return True
            return False

        def enter_paragraphs(self, paragraphs, newline_key="shift+Return", min_x=None):
            for k, paragraph in enumerate(paragraphs):
                if k:
                    self.key(newline_key, newline_key)
                self.type(paragraph, min_x)

        def resize(self, width, height):
            super().resize(width, height)
            self.still()

        def requested(self, prefix, since, exact=False):
            return any(r.split("?")[0] == prefix if exact else r.startswith(prefix) for r in requests[since:])

        def feed(self, prefix, section):
            """Wait for the pane's list; if it is not read, choose its section."""
            if not self.poll(lambda: self.requested(prefix, self.start), 25):
                self.click(section, tries=5)
                self.poll(lambda: self.requested(prefix, self.start), 25)
            time.sleep(2)

        def open_record(self, word, wait_prefix, min_x=0, min_y=0, exact=False):
            """Click a title in a list; Escape back to the list first if it is not shown."""
            since = len(requests)
            for attempt in range(3):
                if self.click(word, min_x=min_x, min_y=min_y, max_y=H - 48, tries=4 if attempt < 2 else 10):
                    break
                self.key("Escape")
            else:
                return False
            if not self.poll(lambda: self.requested(wait_prefix, since, exact), 15):
                self.shot(f"debug-click-did-nothing-{word}")
                self.click(word, min_x=min_x, min_y=min_y, max_y=H - 48, tries=4)
                if not self.poll(lambda: self.requested(wait_prefix, since, exact), 15):
                    print("missing", wait_prefix)
                    return False
            time.sleep(4)
            return True

        def open_chat(self, composer_words, min_x=0, min_y=0, conv_prefix="/api/conversations", since=None):
            """Open the chat unless its composer already shows; return the matched placeholder word."""
            if isinstance(composer_words, str):
                composer_words = (composer_words,)
            since = self.start if since is None else since

            def composer():
                return next((word for word in composer_words
                             if self.find(word, min_x=min_x, min_y=min_y, max_y=H - 48)), None)

            matched = composer()
            if matched:
                if not self.poll(lambda: self.requested(conv_prefix, since), 10):
                    print("missing", conv_prefix)
                return matched
            if not self.click("Chat", min_x=min_x, min_y=min_y, max_y=H - 48, tries=5):
                self.key("c")
            matched = self.poll(composer, 12)
            if not self.poll(lambda: self.requested(conv_prefix, since), 10):
                print("missing", conv_prefix)
            time.sleep(2.5)
            if not matched:
                print("missing chat composer", "/".join(composer_words))
                return None
            return matched

        def thread_point(self, composer_word, min_x=0, min_y=0):
            """A point in the thread: above the composer's placeholder."""
            w = self.find(composer_word, last=True, min_x=min_x, min_y=min_y, max_y=H - 48)
            return (w["left"] + 120, max(min_y + 40, w["top"] - 220)) if w else None

    def session(tag, model, steps):
        if len(sys.argv) > 3 and sys.argv[3] not in ("-", "all", tag):
            return
        library = library_at(root / f"library-{tag}", model)
        start = len(requests)
        try:
            with open_window(ROOT, env, library, OUT, (W, H), log=f"app-{tag}.txt", kind=UI) as ui:
                ui.start = start
                steps(ui)
        except Exception as error:  # Keep the other runs going.
            print(f"missing the rest of run {tag}: {error!r}")
            if DECISIONS_MODE or THEMES_MODE:
                raise

    # --- Run A: one Documents pane. -------------------------------------------

    def documents_run(ui):
        ui.feed("/api/documents?", "Documents")
        ui.shot("00-documents")
        # The button that orders the list has no words: it is left of Add document.
        add = ui.find("Add", min_x=W // 2, max_y=110)
        if add:
            ui.click_at(add["left"] - 50, ui.middle(add)[1])
            if not ui.poll(lambda: ui.find("Writer", min_x=W // 2, max_y=H // 2), 15):
                print("missing the order's menu")
            ui.shot("00b-documents-order")
            ui.key("Escape")
        else:
            print("missing Add document")
        doc1_since = len(requests)
        if not ui.open_record("sandboxed", "/api/documents/3/html", exact=True):
            return
        ui.shot("09-document")
        if ui.open_chat("Reply", conv_prefix=f"/api/conversations/document/{DOC1}", since=doc1_since):
            ui.shot("10-chat")
            more = ui.find_phrase("Show", "more", min_x=W // 2, max_y=H - 48)
            if more:
                ui.click_on(more)
                ui.shot("10b-chat-show-more")
                less = ui.find_phrase("Show", "less", min_x=W // 2, max_y=H - 48)
                if less:
                    ui.click_on(less)
            else:
                print("missing Show more")
            # 11: a long draft, typed with Shift+Enter between paragraphs.
            if ui.click("Reply", min_x=W // 2, last=True, max_y=H - 48, tries=3):
                ui.enter_paragraphs(DRAFT, "shift+Return")
                ui.shot("11-chat-long-draft")
                ui.key("ctrl+a")
                ui.key("BackSpace")
            # 13: the same chat in a narrow window, then scrolled up.
            ui.resize(820, H)
            ui.shot("13-chat-narrow")
            at = ui.thread_point("Reply")
            if at:
                ui.scroll(*at, up=True, times=12)
                ui.shot("13b-chat-narrow-scrolled-up")
                ui.scroll(*at, up=False, times=30)
            else:
                print("missing thread to scroll")
            ui.resize(W, H)
        # 12: a document whose conversation has no entries.
        # Escape stays in the document while its chat is open.
        ui.click("Documents", max_y=110)
        doc2_since = len(requests)
        if ui.open_record("homepage", "/api/documents/4/html", exact=True):
            if ui.open_chat("Message", conv_prefix=f"/api/conversations/document/{DOC2}", since=doc2_since):
                ui.shot("12-chat-empty")
        ui.key("Escape")
        ui.key("Escape")
        quick_min_x = min(220, W // 5)
        # 20/21: Responses list + open answer (answers carry no chat in this build).
        if ui.click("Responses", min_y=H - 48, tries=5, last=True):
            ui.poll(lambda: ui.find("install", min_x=quick_min_x, max_y=H - 48), 15)
            time.sleep(1.5)
            ui.shot("20-responses")
            if ui.click("install", min_x=quick_min_x, max_y=H - 48, tries=5):
                ui.shot("21-response-open")
            ui.click("Responses", min_y=H - 48, tries=3, last=True)
        # 22/23: Notes with its footer (list + open note, then new blank note).
        if ui.click("Notes", min_y=H - 48, tries=5, last=True):
            ui.poll(lambda: ui.find("Questions", min_x=quick_min_x, max_y=H - 48), 15)
            time.sleep(1.5)
            ui.shot("22-notes")
            new_note = ui.find_phrase("New", "note", min_x=quick_min_x, max_y=H - 48)
            if new_note:
                ui.click_on(new_note)
                ui.shot("23-notes-new")
            else:
                print("missing New note")
            ui.click("Notes", min_y=H - 48, tries=3, last=True)
        # 24/25: Decisions queue + a long note being typed (growing field + frame).
        if ui.click("Decisions", min_y=H - 48, tries=5, last=True):
            ui.poll(lambda: ui.find("download", min_x=quick_min_x, max_y=H - 48), 15)
            time.sleep(1.5)
            ui.shot("24-decisions")
            if (ui.click("instead", min_x=quick_min_x, last=True, max_y=H - 48, tries=4)
                    or ui.click("note", min_x=quick_min_x, last=True, max_y=H - 48, tries=3)):
                ui.enter_paragraphs(DECISION_NOTE, "Return", min_x=W // 4)
                ui.shot("25-decision-long-note")
            else:
                print("missing decision note field")
            ui.click("Decisions", min_y=H - 48, tries=3, last=True)


    # --- Run J: a decision with pictures, over an open Document. --------------

    def decisions_run(ui):
        def shot(name):
            """Shoot Decisions; closed, the run ends red rather than draw the Document."""
            ui.shot(name)
            if not any(ui.find(word, min_x=W // 4, max_y=H - 48) for word in ("History", "Submit", "submit")):
                raise RuntimeError(f"Decisions is not open in {name}")

        ui.feed("/api/documents?", "Documents")
        ui.open_record("sandboxed", "/api/documents/3/html", exact=True)
        if not ui.find("Decisions", min_y=H - 48):
            ui.click("you", min_y=H - 48, tries=5)  # A narrow status row folds it under For you.
        ui.click("Decisions", min_y=H - 48, tries=5, last=True)
        ui.poll(lambda: ui.requested("/api/documents/3/media/", 0), 15)
        time.sleep(3)
        shot("60-decision-pictures")
        # The wide picture stands right over the words "The four steps": down to them.
        said = ui.find("four", min_x=W // 4, max_y=H - 48)
        for _ in range(20):
            if said:
                break
            ui.scroll(W // 2, H // 2, times=1)
            said = ui.find("four", min_x=W // 4, max_y=H - 48)
        if not said:
            raise RuntimeError("the wide picture did not come into sight")
        shot("60b-wide-picture")
        ui.click_at(said["left"] + 40, said["top"] - 60, settle=3)
        ui.shot("61-large-picture")
        if ui.find("History", min_x=W // 4, max_y=H - 48):
            raise RuntimeError("the press did not show the picture large")
        ui.key("Escape", settle=2)
        shot("62-large-picture-closed")
        # The rest of the card, each shot about where the one before ended.
        for at in range(20 if H < 600 else 10):
            ui.scroll(W // 2, H // 2, times=3 if H < 600 else 6)
            shot(f"{63 + at}-further-down")

    # --- Run B: one Sheets pane. ----------------------------------------------

    def sheets_run(ui):
        ui.feed("/api/sheets?", "Sheets")
        ui.shot("15-sheets")
        sheet_since = len(requests)
        if not ui.open_record("verification", f"/api/sheets/{SHEET}/tabs/"):
            return
        ui.shot("15-sheet")
        conv_path = f"/api/conversations/sheet/{SHEET}"
        composer = ui.open_chat(("Reply", "Message"), conv_prefix=conv_path, since=sheet_since)
        if composer:
            ui.shot("16-sheet-chat")
            # Select row 1 so the composer picks up a sheet cell anchor before sending.
            if ui.click("older", min_x=min(240, W // 5), max_y=H - 48, tries=4):
                ui.shot("16a-sheet-cell-chosen")
            if ui.click(composer, min_x=W // 2, last=True, max_y=H - 48, tries=3):
                since = len(requests)
                posted_before = len(posted_messages)
                ui.type("Does row 1 still need a retest before the build ships?")
                ui.key("Return")
                post_path = f"{conv_path}/messages"
                if not ui.poll(lambda: ui.requested(f"POST {post_path}", since), 15):
                    print("missing sheet conversation message POST")
                else:
                    sent_bodies = [body for path, body in posted_messages[posted_before:] if path == post_path]
                    if not any(body.get("anchor") for body in sent_bodies):
                        print("missing anchor on sheet message POST")
                time.sleep(1.5)
                ui.shot("16b-sheet-chat-sent")


    # --- Run C: the document and its chat in a pane beside others. -------------

    def beside_run(ui):
        ui.feed("/api/documents?", "Documents")
        x0, y0 = W // 2, int(H * 0.40)
        ui.shot("13c-split")
        doc_since = len(requests)
        if not ui.open_record("sandboxed", "/api/documents/3/html", min_x=x0, min_y=y0, exact=True):
            return
        if ui.open_chat("Reply", min_x=x0, min_y=y0,
                        conv_prefix=f"/api/conversations/document/{DOC1}", since=doc_since):
            ui.shot("13c-chat-beside")
            at = ui.thread_point("Reply", min_x=x0, min_y=y0)
            if at:
                ui.scroll(*at, up=True, times=12)
                ui.shot("13d-chat-beside-scrolled-up")
            else:
                print("missing thread to scroll")

    split = dict(id="000000000010", direction="right", ratio=0.47,
                 first=leaf("000000000003", "documents"),
                 second=dict(id="000000000011", direction="below", ratio=0.42,
                             first=leaf("000000000004", "sheets"), second=leaf("000000000005", "documents")))

    # --- Run E: only board 12, a document whose conversation has no entries. ---

    def empty_run(ui):
        ui.feed("/api/documents?", "Documents")
        since = len(requests)
        if ui.open_record("homepage", "/api/documents/4/html", exact=True):
            ui.open_chat("Message", conv_prefix=f"/api/conversations/document/{DOC2}", since=since)
            ui.shot("12-chat-empty")


    # --- Run D: a document pane at about a third of the window's height. -----

    def short_run(ui):
        ui.feed("/api/documents?", "Documents")
        y0 = int(H * 0.65)
        doc_since = len(requests)
        if not ui.open_record("sandboxed", "/api/documents/3/html", min_y=y0, exact=True):
            return
        if ui.open_chat("Reply", min_y=y0,
                        conv_prefix=f"/api/conversations/document/{DOC1}", since=doc_since):
            if ui.click("Reply", min_x=W // 2, last=True, min_y=y0, max_y=H - 48, tries=4):
                ui.enter_paragraphs(DRAFT + [LAST_THOUGHT], "shift+Return")
                ui.shot("11b-chat-short-pane-long-draft")
                ui.key("ctrl+a")
                ui.key("BackSpace")

    short = dict(id="000000000012", direction="below", ratio=0.67,
                 first=leaf("000000000003", "sheets"),
                 second=leaf("000000000005", "documents"))

    # --- Run F: document bar menus cut out over a scrolled opposite-lightness page. ---

    def menus_run(ui):
        ui.feed("/api/documents?", "Documents")
        if not ui.open_record("verification", "/api/documents/7/html", exact=True):
            return
        chat = ui.poll(lambda: ui.find("Chat", max_y=110), 10)
        if not chat:
            print("missing Chat button in reader bar")
            return
        bar_y = chat["top"] + chat["height"] // 2
        more_x = chat["left"] - 48
        share_word = ui.find("Share", max_y=110) if W >= 900 else None
        if share_word:
            share_x = share_word["left"] + share_word["width"] // 2
            headings_x = share_word["left"] - 47
        else:
            share_x = chat["left"] - 79
            headings_x = chat["left"] - 110
        versions_word = (
            (ui.find("Today", max_y=110) or ui.find("Yesterday", max_y=110))
            if W >= 900
            else None
        )

        # Scroll below the first heading and let the counter advance past tick 1.
        page_x = (280 + W) // 2
        ui.scroll(page_x, H // 2, up=False, times=10)
        time.sleep(2.2)
        ui.shot("30-menus-before")

        # 1. Headings open, then scrolled.
        ui.click_at(headings_x, bar_y)
        ui.shot("31-menu-headings")
        ui.scroll(max(80, headings_x - 40), bar_y + 180, up=False, times=10)
        ui.shot("31b-menu-headings-scrolled")
        ui.key("Escape")

        # 2. Versions open (on the bar when wide, under More when narrow).
        if versions_word:
            ui.click_on(versions_word)
        elif W >= 900:
            ui.click_at(headings_x - 50, bar_y)
        else:
            ui.click_at(more_x, bar_y)
            ui.click("Versions", max_y=H - 48, tries=5)
        ui.shot("32-menu-versions")
        ui.key("Escape")

        # 3. More open.
        ui.click_at(more_x, bar_y)
        ui.shot("33-menu-more")
        ui.key("Escape")

        # 4. Share open.
        ui.click_at(share_x, bar_y)
        ui.shot("34-menu-share")
        ui.key("Escape")
        ui.shot("35-menus-after-close")

        # 5. Menu closed by a real press on the visible page (which also gives the page focus).
        ui.click_at(more_x, bar_y)
        ui.click_at(max(310, W // 4), H // 2)
        ui.shot("36-menu-closed-by-page-click")

        # 6. Menu closed by Escape after the page held focus from the click above.
        ui.click_at(more_x, bar_y)
        ui.key("Escape")
        ui.shot("37-menu-closed-by-escape-after-page-focus")

        # 7. Choosing a heading from the scrolled Headings menu jumps to it.
        ui.click_at(headings_x, bar_y)
        ui.scroll(max(80, headings_x - 40), bar_y + 180, up=False, times=10)
        if not ui.click("Lantern", min_y=bar_y + 20, max_y=H - 20, tries=5):
            ui.key("Escape")
        else:
            time.sleep(1.5)
        ui.shot("38-menu-heading-chosen")

        # 8. Settings open over the page together with an open bar menu.
        ui.click_at(more_x, bar_y)
        ui.key("ctrl+comma")
        ui.shot("39-menu-with-settings")
        ui.key("Escape")
        ui.key("Escape")

    # --- Run G: narrow document chat (covering at 700x600, capped side-by-side at
    # 820x600, and two panes at 1440x900), open and closed again. ---

    narrow_two_panes = dict(
        id="000000000013",
        direction="right",
        ratio=0.5,
        first=leaf("000000000003", "documents"),
        second=leaf("000000000005", "documents"),
    )

    def narrow_run(ui):
        ui.feed("/api/documents?", "Documents")
        pane_min_x = (270 + W) // 2 if W >= 1000 else 270
        doc_since = len(requests)
        if not ui.open_record("sandboxed", "/api/documents/3/html", min_x=pane_min_x, exact=True):
            return
        chat_btn = ui.poll(lambda: ui.find("Chat", min_x=pane_min_x, max_y=110), 10)
        if not chat_btn:
            print("missing Chat button in narrow reader bar")
            return
        ui.shot("40-narrow-chat-before")
        if not ui.open_chat(
            "Reply",
            min_x=pane_min_x,
            conv_prefix=f"/api/conversations/document/{DOC1}",
            since=doc_since,
        ):
            return
        ui.shot("41-narrow-chat-open")
        ui.click_on(chat_btn)
        ui.poll(lambda: not ui.find("Reply", min_x=pane_min_x, max_y=H - 48), 10)
        time.sleep(1.5)
        ui.shot("42-narrow-chat-closed")

    # --- Run H: the Share menu while a share is sent; the other profile's Share waits. ---

    def share_run(ui):
        ui.feed("/api/documents?", "Documents")
        if not ui.open_record("homepage", "/api/documents/4/html", exact=True):
            return
        share = ui.click("Share", min_x=W // 2, max_y=110)
        if share:
            menu = dict(min_x=W // 2, min_y=share["top"] + 24, max_y=H // 2)
            # The last one is the second profile's.
            if ui.wait("Meadow", **menu) and ui.click("Share", last=True, settle=0, **menu):
                ui.wait("Sharing", **menu)
                ui.shot("43-share-sending")

    # --- Run I: Documents that bring colours of their own, in the theme, and
    # after the theme was changed over an open one. ---

    def themes_run(ui):
        import tomllib
        from change import TOKENS, find_card

        ui.feed("/api/documents?", "Documents")
        if ui.open_record("sandboxed", "/api/documents/3/html", exact=True):
            ui.shot("50-white-sheet-on-grey")
            ui.key("Escape")
        if ui.open_record("overlay", "/api/documents/7/html", exact=True):
            ui.shot("50-white-paper-on-a-dark-page")
            ui.key("Escape")
        if not ui.open_record("homepage", "/api/documents/4/html", exact=True):
            raise AssertionError("missing the document for the theme changes")
        ui.shot("51-page-of-the-theme")
        # Appearance starts after the compact icon rail or the full page list.
        # Dark and Light start at the left of the first column. The same word
        # farther right can be the end of a name such as Gruvbox Dark.
        size = TOKENS["size"]
        inset = max(24, (W - int(size["settings_width"])) // 2)
        page = 8 + 44 if W < 720 else inset + int(size["settings_nav"])
        cards = dict(min_x=page, max_x=page + 150, min_y=120, max_y=H - 16)
        settings = root / "config/agent-interface/settings.toml"

        def saved():
            return tomllib.loads(settings.read_text()).get("theme")

        for name in (("Light", "Dark") if THEME == "dark" else ("Dark", "Light")):
            ui.key("ctrl+comma", settle=3)
            for _ in range(12):
                card = find_card(ui, name, cards)
                if card and card["left"] < page + 65:
                    break
                ui.scroll(W // 2, H // 2, up=name == "Dark", times=2)
            else:
                raise AssertionError(f"missing the {name} card in Appearance")
            ui.shot(f"52-settings-before-{name.lower()}")
            ui.click_on(card)
            if not ui.poll(lambda: saved() == name.lower(), 20):
                raise AssertionError(f"clicked {name}, saved theme is {saved()!r}")
            ui.key("Escape", settle=4)
            ui.shot(f"53-changed-to-{name.lower()}")

    try:
        with window_manager(env, OUT):
            session("documents", layout(leaf("000000000003", "documents"), "000000000003"), documents_run)
            session("sheets", layout(leaf("000000000003", "sheets"), "000000000003"), sheets_run)
            session("beside", layout(split, "000000000005"), beside_run)
            session("short", layout(short, "000000000005"), short_run)
            if len(sys.argv) > 3 and sys.argv[3] == "empty":
                session("empty", layout(leaf("000000000005", "documents"), "000000000005"), empty_run)
            if MENUS_MODE:
                session("menus", layout(leaf("000000000003", "documents"), "000000000003"), menus_run)
            if len(sys.argv) > 3 and sys.argv[3] == "narrow":
                narrow_model = (
                    layout(narrow_two_panes, "000000000005")
                    if W >= 1000
                    else layout(leaf("000000000003", "documents"), "000000000003")
                )
                session("narrow", narrow_model, narrow_run)
            if THEMES_MODE:
                session("themes", layout(leaf("000000000003", "documents"), "000000000003"), themes_run)
            if DECISIONS_MODE:
                session("decisions", layout(leaf("000000000003", "documents"), "000000000003"), decisions_run)
            if SHARE_MODE:
                session("share", layout(leaf("000000000003", "documents"), "000000000003"), share_run)
    finally:
        (OUT / "requests.json").write_text(json.dumps(requests, indent=2))
        server.shutdown()
        server.server_close()
    print("done")
