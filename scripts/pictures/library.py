#!/usr/bin/env python3
"""Shoot the Documents and Sheets lists and readers under Xvfb (boards 07-09, 14-16).

Usage: xvfb-run -a -s "-screen 0 1800x1100x24" dbus-run-session \
         python3 library.py ROOT OUT - THEME WIDTH HEIGHT
Everything (HOME, XDG, tmux) is private to this run; the provider is fake and
every name and text below is invented sample data.
"""
import hashlib, json, os, sys, tempfile, time
from datetime import datetime, timedelta, timezone
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
ROOT, OUT = Path(sys.argv[1]), Path(sys.argv[2])
VIEW = sys.argv[3] if len(sys.argv) > 3 else "-"
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
PANEL = 250
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()
import http.server
from linux_smoke import (DEFAULT_MACHINE, DEFAULT_PROFILE, prepare_profile_env, send_json,
                         start_unix_server, wait_for, write_library)
from change import over_a_change, pixels
from window import open_window, window_manager

# One clock for the runs of one draw.sh: change.py compares two of them.
NOW = datetime.fromtimestamp(int(os.environ.get("CLOCK", time.time())), timezone.utc)


def ago(hours):
    return (NOW - timedelta(hours=hours)).strftime("%Y-%m-%dT%H:%M:%SZ")


def hexid(n, width=32):
    return hashlib.sha256(str(n).encode()).hexdigest()[:width]


WRITERS = ["researcher", "builder", "planner", "website", "service", "reviewer"]

ARTICLE = """<h1>How sandboxed agents use the tools their owner has signed into</h1>
<p class="lede">An agent in a sandbox cannot see your sign-ins, and it should not. It can still get work done
with them: it asks for one exact command, you allow it, and the service runs it on the agent's behalf.</p>
<h2>The path of one request</h2>
<p>Nothing about your account enters the sandbox. The agent names the program, its arguments and the folder.
You see exactly that, and nothing runs until you answer.</p>
<h2>What you see</h2>
<h3>On the agent's card</h3>
<p>The request appears on the agent's own card and under Decisions. It shows the command as it will run,
never a description of it.</p>
<ul><li><b>Once</b> runs this command one time.</li><li><b>Always</b> keeps the same command for this agent
until you take it back.</li><li><b>Decline</b> tells the agent why, in your words if you add them.</li></ul>
<h2>What is refused</h2>
<p>A request is refused before it reaches you when allowing it would hand over more than one command.</p>
<table><tr><th>Asked for</th><th>Why it is refused</th></tr>
<tr><td><b>A shell</b></td><td><code>sh -c</code> would carry any other command inside it</td></tr>
<tr><td><b>A pattern</b></td><td><code>git *</code> is a set of commands, not one</td></tr></table>
""" + "".join(f"<h2>Section {k}</h2><p>{'A longer paragraph so the reader scrolls. ' * 12}</p>" for k in range(1, 8))

# (title, summary, writer index, hours ago, has an earlier revision)
DOCS = [
    ("Who can finish the work? How the agents are arranged", "What four research teams changed, and how eleven agents now share the work between them.", 0, 2, False),
    ("Overnight release hardening, and the decisions it leaves you", "All four stages are done. Two decisions wait on you: the signature and the notes.", 1, 5, True),
    ("How sandboxed agents use the tools their owner has signed into", "One exact command, allowed by you, run on the agent's behalf.", 0, 8, True),
    ("Approved commands, secret cleanup and SSH: what the app and the service agree on", "The whole SSH proposal: its shape, its screens and what each side owns.", 2, 26, True),
    ("Session isolation and recovery across the three CLIs", "What each CLI loads on its own, what survives a restart and what does not.", 0, 30, False),
    ("Open issues and the decisions that are settled", "All six are settled. None of them needs you.", 0, 34, False),
    ("Friction review: the app and the service together", "Where people get stuck, in the order they meet it, with the file and line behind each finding.", 0, 24 * 3, False),
    ("What can the next person do without you?", "Two decisions a teammate can check on their own.", 5, 24 * 4, False),
    ("Accounts and usage: the wire contract", "The first shapes for the app, with the ten percent warning and what happens at the limit.", 4, 24 * 6, False),
    ("Security and access: the blueprint", "Who may do what, which boundary holds it, and how you take it back.", 0, 24 * 11, False),
    ("Naming and the move to the new command", "Spelling, installing, permissions and what happens to scripts that use the old name.", 4, 24 * 12, False),
    ("The scenario corpus, scenario by scenario", None, 4, 24 * 14, False),
    ("January homepage: two directions", "One leads with the product at work, the other with a sentence.", 3, 24 * 40, False),
]

SHEET_TABS = ["Summary", "Coverage", "Test rounds", "Issues"]
ISSUES = [
    ("I-14", "Core", "Linux", "An account was signed out after its token renewed while the service was stopping.",
     "The old token was dropped before the new one was written.", "Write the new token first, then replace the old one in one step.", "passed",
     "Forty renewals against a stopped clock. None lost the account."),
    ("I-13", "Core", "both", "Two messages to one agent arrived in the wrong order after a restart.",
     "The queue was read by time, and both had the same second.", "Order by the number each message gets when it is accepted.", "passed", ""),
    ("I-12", "App", "macOS", "The first tab stayed empty for four seconds after an update.",
     "The shell was asked for its folder before it had started.", "Show the terminal at once and fill in the folder when it is known.", "passed",
     "Now 0.4 seconds, measured on both machines."),
    ("I-09", "App", "both", "A pinned page showed the picture of its earlier version.",
     "The picture was kept under the page's name, not its version.", "Keep one picture for each version.", "open", "Harmless. Opening the page corrects it."),
    ("I-04", "App", "Linux", "Menus opened behind the window on one desktop.",
     "That desktop does not say which window is in front.", "Not decided.", "open", "Seen on one machine only."),
] * 3
SHEETS = [
    ("Release verification, 21 December", 1, 5),
    ("Launch tracker", 0, 24 * 20),
    ("Performance tracker", 2, 24 * 21),
    ("Which models run where", 5, 22),
    ("Questions from the first users", 3, 24 * 2),
    ("Dependencies and their licences", 2, 24 * 4),
    ("Scenario corpus: what each run proved", 4, 24 * 9),
    ("Names we considered", 0, 24 * 28),
]
# Descriptions as board 14 gives them; a sheet not named here has none.
SHEET_ABOUT = {
    "Which models run where": "Each standing agent, its model and why it has it.",
    "Questions from the first users": "What they asked, how often, and where the answer is now.",
    "Dependencies and their licences": "Every crate the app ships with.",
    "Scenario corpus: what each run proved": "One line for each scenario, with the number of runs behind it.",
}


def doc_meta(k):
    title, summary, w, hours, revised = DOCS[k]
    html = ARTICLE.replace(DOCS[2][0], title)
    return dict(id=100 + k, document_id=hexid(k), author_id=hexid(w + 50), author_name=WRITERS[w],
                agent_name=WRITERS[w], title=title, created_at=ago(hours), content_bytes=len(html.encode()),
                content_sha256=hashlib.sha256(html.encode()).hexdigest(), supersedes_id=(50 + k) if revised else None,
                superseded_by=None, **({"summary": summary} if summary else {})), html


def sheet_record(k):
    title, w, hours = SHEETS[k]
    tabs = [dict(tab_id=hexid(f"{k}-{t}"), name=name, row_count=len(ISSUES) + 1 if name == "Issues" else 6,
                 column_count=9 if name == "Issues" else 3, view=dict(filters=[], header_row_id=hexid(f"{k}-{t}-r0"), sort=[]))
            for t, name in enumerate(SHEET_TABS)]
    rev = hexid(f"rev{k}")
    return dict(sheet_id=hexid(f"sheet{k}"), title=title, author_id=hexid(w + 50), author_name=WRITERS[w],
                created_at=ago(hours + 48), current_revision_id=rev, agent_name=WRITERS[w], revision_id=rev,
                parent_revision_id=hexid(f"prev{k}"), updated_at=ago(hours), editor_kind="agent",
                editor_id=hexid(w + 50), editor_name=WRITERS[w], calculation_engine="ironcalc",
                calculation_version="0.9.1", content_sha256=hexid(f"sha{k}", 64), tabs=tabs,
                **({"description": SHEET_ABOUT[title]} if title in SHEET_ABOUT else {}))


def sheet_range(k, tab_id):
    record = sheet_record(k)
    t = next(i for i, tab in enumerate(record["tabs"]) if tab["tab_id"] == tab_id)
    if SHEET_TABS[t] == "Issues":
        # A number column beside sentences and pills, as board 15 shows.
        grid = [("ID", "Where", "Machine", "Runs", "What went wrong", "Why", "Fix", "Retest", "Note")] + [
            row[:3] + (str(40 - 3 * i),) + row[3:] for i, row in enumerate(ISSUES)]
    else:
        grid = [("What", "Count", "Note"), ("Areas covered", "18", "Linux and macOS, both from a clean install."),
                ("Rounds run", "65", "The last eleven after the final fixes."), ("Issues found", "14", "Each has a cause, not only a fix."),
                ("Fixed and retested", "12", "On the machine where it was found."), ("Still open", "2", "Neither blocks the release.")]
    rows = [dict(row_id=hexid(f"{k}-{t}-r{r}"), index=r + 1) for r in range(len(grid))]
    cols = [dict(column_id=hexid(f"{k}-{t}-c{c}"), index=c + 1) for c in range(len(grid[0]))]
    cells = []
    for r, line in enumerate(grid):
        for c, text in enumerate(line):
            if not text:
                continue
            number = text.isdigit()
            value = dict(kind="number", value=float(text)) if number else dict(kind="text", value=text)
            cells.append(dict(row_id=rows[r]["row_id"], column_id=cols[c]["column_id"], display=text, input=value,
                              number_format=None, value=value))
    return dict(sheet_id=record["sheet_id"], revision_id=record["revision_id"], tab_id=tab_id, order="view",
                total_rows=len(rows), total_columns=len(cols), rows=rows, columns=cols, cells=cells, next_row_offset=None)


def responses_counted(picture):
    """Whether the bar at the window's foot has the number after Responses, which
    comes long after the rest: a line, Decisions, Responses and Notes stand apart
    in its left half, and with the number they are five."""
    width, height, points = pixels(picture)

    def inked(x):
        # Unlike the empty middle of the bar in the same row.
        return any(abs(points[(y * width + x) * 3 + c] - points[(y * width + width // 2) * 3 + c]) > 40
                   for y in range(height - 32, height - 14) for c in range(3))

    ink = [x for x in range(PANEL + 34, width // 2) if inked(x)]
    return 1 + sum(after - before > 4 for before, after in zip(ink, ink[1:])) == 5


with tempfile.TemporaryDirectory(prefix="ai-library-") as d:
    root = Path(d)
    env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n')
    origin = "bound:" + json.dumps([DEFAULT_PROFILE, DEFAULT_MACHINE, DEFAULT_MACHINE], separators=(",", ":"))
    pinned_docs = {f"{origin}|{doc_meta(k)[0]['document_id']}": doc_meta(k)[0] for k in (9, 2, 12)}
    (root / "config/agent-interface/pins.json").write_text(json.dumps(dict(
        documents=pinned_docs, sheets=[f"{origin}|{sheet_record(k)['sheet_id']}" for k in (0, 1, 2)], responses=[])))
    requests = []
    by_id = {}
    for k in range(len(DOCS)):
        meta, html = doc_meta(k)
        by_id[str(meta["id"])] = (meta, html)
    sheets = {sheet_record(k)["sheet_id"]: k for k in range(len(SHEETS))}

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            path = self.path.split("?", 1)[0]
            parts = path.strip("/").split("/")
            status, body = 200, dict(items=[], has_more=False, next_cursor=None, next_before_id=None)
            if path == "/health":
                body = dict(status="ok", version="0.5.2")
            elif path == "/api/profile":
                body = served
            elif path == "/api/documents":
                body = dict(items=[by_id[str(100 + k)][0] for k in range(len(DOCS))], has_more=False, next_before_id=None)
            elif parts[:2] == ["api", "documents"] and len(parts) >= 3 and parts[2] in by_id:
                meta, html = by_id[parts[2]]
                body = dict(meta, html=html) if len(parts) == 3 else html
                if len(parts) == 4 and parts[3] == "html":
                    data = html.encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "text/html; charset=utf-8")
                    self.send_header("Content-Length", str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                    return
            elif parts[:2] == ["api", "documents"] and len(parts) == 4 and parts[3] == "revisions":
                k = next((k for k in range(len(DOCS)) if doc_meta(k)[0]["document_id"] == parts[2]), None)
                if k is not None:
                    meta = doc_meta(k)[0]
                    items = [dict(revision_id=str(meta["id"]), label="rev 2", created_at=meta["created_at"],
                                  author_id=meta["author_id"], author_name=meta["author_name"], agent_name=meta["agent_name"])]
                    if meta["supersedes_id"]:
                        items.append(dict(items[0], revision_id=str(meta["supersedes_id"]), label="rev 1", created_at=ago(24 * 5)))
                    body = dict(items=items, has_more=False, next_before_id=None)
            elif path == "/api/sheets":
                body = dict(items=[sheet_record(k) for k in range(len(SHEETS))], next_cursor=None)
            elif parts[:2] == ["api", "sheets"] and len(parts) >= 3 and parts[2] in sheets:
                k = sheets[parts[2]]
                if len(parts) == 3:
                    body = sheet_record(k)
                elif parts[3] == "revisions":
                    body = dict(items=[sheet_record(k)], next_cursor=None)
                elif parts[3] == "tabs" and len(parts) == 6 and parts[5] == "range":
                    body = sheet_range(k, parts[4])
            elif path == "/api/responses":
                body = dict(items=[dict(id=7 - k, author_name=WRITERS[k], author_id=hexid(k + 50), agent_name=WRITERS[k],
                                        created_at=ago(k + 1), conversation_id=None, superseded_by=None,
                                        response=dict(question=q, answer=a, action=""))
                                   for k, (q, a) in enumerate([("Is the release ready?", "Yes. Both machines pass, and the notes are written."),
                                                               ("Which sheet holds the issues?", "The Issues tab of the release verification sheet.")])],
                            has_more=False)
            elif path.startswith("/api/conversations") or path == "/api/stream":
                status, body = 404, {}
            send_json(self, status, body)

        def do_POST(self):
            requests.append("POST " + self.path)
            send_json(self, 404, {})

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)

    def leaf(n, feed):
        return dict(id=f"{n:012d}", agent=None, view="reports", view_feed=feed)

    docs_tab = dict(id="000000000002", name="Documents", focus="000000000003", tree=leaf(3, "documents"))
    sheets_tab = dict(id="000000000004", name="Sheets", focus="000000000005", tree=leaf(5, "sheets"))
    split = dict(id="000000000006", name="Beside", focus="000000000008", tree=dict(
        id="000000000009", direction="right", ratio=0.5,
        first=dict(id="000000000007", agent=None), second=leaf(8, "documents")))
    model = dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Sample space", profile_id=served["profile_id"], selected="000000000002",
             tabs=[docs_tab, sheets_tab, split])])
    library = write_library(root, model)

    def opened(ui):
        """Open the pinned document, whose card then has a picture of its page;
        for the library, go back to the list. Returns what went wrong."""
        wait_for(lambda: "/api/documents" in " ".join(requests), "documents read", 60)
        if not ui.click("sandboxed", tries=30, min_x=PANEL):
            return "the document was not found"
        if not ui.poll((root / "config/agent-interface/pictures.json").exists, 60):
            return "no picture of the document's page was kept"
        if VIEW == "change:library":
            ui.key("Escape")
            if not ui.wait("Overnight", tries=30, min_x=PANEL):
                return "the list did not come back"
        current = OUT / "current.png"
        if not ui.poll(lambda: ui.grab(current) or responses_counted(current), 120):
            return "the number of responses did not come"
        return None

    try:
        if VIEW.startswith("change:"):
            with window_manager(env, OUT), open_window(ROOT, env, library, OUT, (W, H)) as ui:
                wrong = opened(ui) or over_a_change(ui, root, THEME)
            sys.exit(wrong)
        with window_manager(env, OUT), open_window(ROOT, env, library, OUT, (W, H)) as ui:
            def tab(n):
                ui.key(f"alt+{n}")

            # 07: Documents list.
            wait_for(lambda: "/api/documents" in " ".join(requests), "documents read", 60)
            time.sleep(4)
            ui.shot("07-documents")
            # 08: a document opened.
            if ui.click("sandboxed", tries=6, min_x=PANEL):
                time.sleep(4)
                ui.shot("08-a-document")
                # The version menu, then Share's.
                for word, name in (("Today", "08b-menu-version"), ("Share", "08c-menu-share")):
                    if ui.click(word, tries=4, min_x=W // 2, max_y=100):
                        ui.shot(name)
                        ui.key("Escape")
                # The More and Headings buttons have no words: they sit just right and
                # left of Share (its text starts 29 px into its button; bar gap ~8;
                # button 26).
                sh = ui.poll(lambda: ui.find("Share", min_x=W // 2, max_y=100), 4)
                if sh:
                    ui.click_at(sh["left"] + sh["width"] + 30, ui.middle(sh)[1])
                    ui.shot("08c-menu-more")
                    ui.key("Escape")
                    hx, hy = sh["left"] - 50, ui.middle(sh)[1]
                    ui.click_at(hx, hy)
                    ui.shot("08d-menu-headings")
                    # Choose the last heading: the page must really move.
                    last = None
                    for _ in range(6):
                        last = ui.find("Section", min_x=PANEL, last=True)
                        if last:
                            break
                        time.sleep(0.5)
                    if last:
                        ui.click_on(last, settle=3)
                        ui.shot("08e-heading-chosen")
                    else:
                        ui.key("Escape")
            # 14 / 15: Sheets list and a sheet.
            tab(2)
            wait_for(lambda: "/api/sheets" in " ".join(requests), "sheets read", 60)
            time.sleep(4)
            ui.shot("14-sheets")
            if ui.click("verification", tries=6, min_x=PANEL) or ui.click("Release", tries=2, min_x=PANEL):
                time.sleep(4)
                ui.shot("15-a-sheet")
                # The Issues tab: sentences, a number column and pills together.
                if ui.click("Issues", tries=2, last=True, min_x=PANEL):
                    time.sleep(3)
                    ui.shot("15b-a-sheet-issues")
                if ui.click("Chat", tries=2, min_x=PANEL):
                    ui.shot("16-a-sheet-and-its-chat")
                    ui.click("Chat", tries=2, min_x=PANEL)
            # 09: a document beside a terminal, in a half-width pane.
            tab(3)
            time.sleep(4)
            ui.shot("09-documents-beside")
            if ui.click("sandboxed", min_x=W // 2, tries=6):
                time.sleep(4)
                ui.shot("09-a-document-beside")
            # Responses (quick view, owned elsewhere): must look the same before and after.
            tab(1)
            if ui.click("Responses", last=True, min_x=PANEL, min_y=H // 2, settle=3):
                ui.shot("30-responses")
                ui.key("Escape")
            # Narrow window: the lists and a reader in a narrow pane.
            for w, h in ((1100, 900), (760, 800)):
                ui.resize(w, h)
                ui.shot(f"20-narrow-{w}-document")
            ui.key("Escape")
            ui.shot("21-narrow-documents")
            print("done")
    finally:
        (OUT / "requests.json").write_text(json.dumps(requests, indent=2))
        server.shutdown()
        server.server_close()
