#!/usr/bin/env python3
"""Render a retained Document in a disposable Xvfb desktop and provider fixture.

Run under xvfb-run + dbus-run-session as a normal user. Never disables WebKit's
process sandbox. Uses no live provider, real home, credentials or tmux server.
"""
import csv
import hashlib
import http.server
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

from linux_smoke import (
    ROOT,
    prepare_output,
    prepare_profile_env,
    run_command,
    send_json,
    start_unix_server,
    terminate_processes,
    wait_for as wait_until,
    write_library,
)

SCALE = int(os.environ.get("DOCUMENT_TEST_SCALE", "100"))
DPI = int(os.environ.get("DOCUMENT_TEST_DPI", "96"))
assert SCALE in (100, 150) and DPI in (96, 144, 192)
INHERITED = (SCALE, DPI) == (100, 144)
THEME = "light" if INHERITED else "dark"
OUTPUT = prepare_output(ROOT / "target/linux-documents-smoke" / f"{SCALE}-{DPI}")


def wait_for(check, label):
    return wait_until(check, label, seconds=40)


with tempfile.TemporaryDirectory(prefix="document-smoke-") as directory:
    root = Path(directory)
    env, served, socket_path = prepare_profile_env(
        root,
        # An address of ibus given here would go before that of this script's own.
        extra_pop_keys=("WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS", "IBUS_ADDRESS", "IBUS_ADDRESS_FILE"),
        settings_prefix=f'theme = "{THEME}"\ninterface_size = {SCALE}\n',
    )
    # Once installed, ibus' module for GTK is taken for each language that no other
    # module names, as for C, its daemon running or not. Only the start that is about
    # ibus uses it.
    env['GTK_IM_MODULE'] = 'gtk-im-context-simple'
    leaks = []

    class Trap(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            leaks.append(self.path)
            self.send_response(200)
            self.end_headers()
        def log_message(self, *_):
            pass

    trap = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Trap)
    threading.Thread(target=trap.serve_forever, daemon=True).start()
    target = f'http://127.0.0.1:{trap.server_port}'
    # Warm paper with either its own ink or ink inherited from the dark body.
    # Keep white paper over grey at the other sizes.
    warm = INHERITED or (SCALE, DPI) == (150, 96)
    before_paper = ''
    if warm:
        ink = 'body' if INHERITED else 'main'
        colours = ('body { background: #1e293b; } main { background: #fffaf0; } footer { color: white; }'
                   'nav { background: rgba(255,255,255,.1); } nav span { color: #fff; }'
                   '.light { color: #fff; } #chip { background: #1e293b; } .late { color: #fff; }'
                   + ink + ' { color: #334155; }')
        # Split the outside text around main so it still holds the middle half.
        before_paper = ('<nav><span>Navigation</span></nav>'
                        '<span class="light">Caption</span> <span class="light" id="chip">Chip</span>')
    else:
        colours = 'body { background: #ddd; color: black; } main { background: white; }'
    html = '''<!doctype html><html><head><meta charset="utf-8"><style>
PAGE_COLOURS
body { font: 24px sans-serif; padding: 24px; } button, input { font: inherit; margin: 12px; border: 0; padding: 8px; }
</style></head><body>BEFORE_PAPER<main><h1>THEMING</h1><p id="result" style="background: rgba(0,0,0,.22)">WAITING</p>
<input id="file" type="file" hidden>
<button onclick="window.addEventListener('keydown',e=>{if(e.key==='Escape'){e.preventDefault();this.textContent='ESCAPEKEPT'}},{once:true});this.textContent='ESCAPEREADY'">ESCAPETEST</button>
<dialog>A dialog</dialog><button onclick="const box=this.previousElementSibling;box.addEventListener('close',()=>this.textContent='DIALOGSHUT');box.showModal();this.textContent='DIALOGOPEN'">DIALOGTEST</button>
<button onclick="document.getElementById('file').click();this.textContent='FILEBLOCKED'">FILETEST</button>
<p><a href="TARGET/navigation">NAVTEST</a> <button onclick="window.open('TARGET/popup');this.textContent='POPUPBLOCKED'">POPUPTEST</button>
<label><span>WORDTEST</span> <input size="4" onfocus="this.previousElementSibling.textContent='WORDREADY'" oninput="this.previousElementSibling.textContent={'안 ':'WORDFINISHED','안 안':'WORDENDED'}[this.value]||'WORDOTHER'"></label>
<button onclick="const field=document.querySelector('label input');field.addEventListener('keydown',()=>{for(const end=Date.now()+1000;Date.now()<end;);});field.focus()">SLOWTEST</button></p></main><footer>CAPTION</footer>
<p style="margin-top: 100vh">FURTHERDOWN</p>
<script>
// Force layout while the parser is still running. The scrollbar must
// already have the width it will have once the host applies the theme.
function scrollbar() {
  const root = document.documentElement;
  const gutter = innerWidth - root.clientWidth;
  const width = parseFloat(getComputedStyle(root, '::-webkit-scrollbar').width);
  return {gutter, width};
}
const first = scrollbar();
// A page can add rules to its first sheet while it is still being parsed.
document.styleSheets[0].insertRule('#result { text-align: center; }');
const centered = () => getComputedStyle(result).textAlign === 'center';
const initiallyCentered = centered();
// Read after the host has applied its palette, not the authored CSS alone.
window.addEventListener('load', async () => {
  const final = scrollbar();
  if (!(first.width > 0 && first.width === final.width && Math.abs(first.gutter - final.gutter) <= 1)) {
    document.querySelector('h1').textContent = 'LATEBAR';
    return;
  }
  if (!initiallyCentered || !centered()) {
    document.querySelector('h1').textContent = initiallyCentered ? 'RULELOST' : 'RULEFAILED';
    return;
  }
  const ctx = document.createElement('canvas').getContext('2d');
  const pixel = (...fills) => {
    ctx.clearRect(0, 0, 1, 1);
    for (const fill of fills) {
      ctx.fillStyle = fill;
      ctx.fillRect(0, 0, 1, 1);
    }
    return [...ctx.getImageData(0, 0, 1, 1).data];
  };
  const [r, g, b, alpha] = pixel(getComputedStyle(result).backgroundColor);
  const main = getComputedStyle(document.querySelector('main'));
  const sheet = pixel(main.backgroundColor);
  const theme = name => pixel(getComputedStyle(document.documentElement).getPropertyValue(name).trim());
  const caption = document.querySelector('footer');
  if (caption.textContent) {
    const bodyStyle = getComputedStyle(document.body);
    const body = pixel(bodyStyle.backgroundColor);
    const luminance = ([r, g, b]) => {
      const linear = v => v <= 10 ? v / 3294.6 : ((v / 255 + 0.055) / 1.055) ** 2.4;
      return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    };
    const contrast = (colour, ...fills) => {
      const a = luminance(pixel(...fills, colour)) + 0.05, b = luminance(pixel(...fills)) + 0.05;
      return Math.max(a, b) / Math.min(a, b);
    };
    const ground = bodyStyle.backgroundColor;
    const page = luminance(theme('--ai-background'));
    if (body.join() !== theme('--ai-surface').join()
        || Math.abs(luminance(sheet) - page) > Math.abs(luminance(body) - page)
        || contrast(main.color, main.backgroundColor) < 4.5 || (INHERITED_INK && contrast(bodyStyle.color, ground) < 4.5)
        || contrast(getComputedStyle(caption).color, ground) < 4.5) {
      document.querySelector('h1').textContent = 'BADPAPER';
      return;
    }
    const style = selector => getComputedStyle(document.querySelector(selector));
    const chip = style('#chip');
    const nav = contrast(style('nav span').color, ground, style('nav').backgroundColor);
    const shared = contrast(style('.light').color, ground);
    const badge = contrast(chip.color, ground, chip.backgroundColor);
    const heading = document.querySelector('h1');
    // White maps to the theme's page on this paper. Leave it there on the chip.
    if (Math.min(nav, shared, badge) < 4.5 || pixel(chip.color).join() !== theme('--ai-background').join()) {
      heading.textContent = 'BADINK';
      heading.after(`Nav ${nav.toFixed(3)}   Caption ${shared.toFixed(3)}   Chip ${badge.toFixed(3)}`);
      return;
    }
    // Let the load pass finish. A spacing edit must keep the correction,
    // but a new colour from the page must replace it and survive another edit.
    const settle = () => new Promise(resolve => setTimeout(resolve, 50));
    const subject = document.querySelector('.light');
    await settle();
    const current = getComputedStyle(subject);
    const corrected = current.color;
    subject.style.marginLeft = '1px';
    await settle();
    const margin = contrast(current.color, ground);
    subject.setAttribute('style', 'margin-left: 3px');
    await settle();
    if (margin < 4.5 || current.color !== corrected || contrast(chip.color, ground, chip.backgroundColor) !== badge) {
      heading.textContent = 'BADMARGIN';
      return;
    }
    // On the same opaque fill the caption should have the chip's ink.
    subject.style.backgroundColor = '#1e293b';
    await settle();
    const filled = contrast(current.color, ground, current.backgroundColor);
    const sameChip = current.backgroundColor === chip.backgroundColor && current.color === chip.color;
    subject.style.removeProperty('background-color');
    await settle();
    if (!sameChip || filled !== badge || current.color !== corrected || pixel(current.backgroundColor)[3]) {
      heading.textContent = 'BADFILL';
      return;
    }
    subject.style.color = '#000';
    await settle();
    const usesBlack = () => pixel(current.color).join() === theme('--ai-text').join();
    const changed = usesBlack();
    subject.style.marginLeft = '2px';
    await settle();
    const kept = usesBlack();
    subject.style.removeProperty('color');
    await settle();
    if (!changed || !kept || current.color !== corrected) {
      heading.textContent = 'BADSCRIPT';
      return;
    }
    subject.style.color = '#000';
    await settle();
    // One caption joins the shared rule. The other matches a previously
    // unused rule only after a class change. Keep them on opposite sides of main.
    const added = document.createElement('span');
    added.className = 'light';
    added.textContent = ' Added';
    subject.after(added);
    const late = document.createElement('span');
    late.textContent = 'Later';
    caption.before(late);
    await settle();
    const inserted = contrast(getComputedStyle(added).color, ground);
    late.className = 'late';
    await settle();
    if (inserted < 4.5 || [added, late].some(el => contrast(getComputedStyle(el).color, ground) < 4.5)
        || !usesBlack() || contrast(chip.color, ground, chip.backgroundColor) !== badge) {
      heading.textContent = 'BADADDED';
      return;
    }
  } else if (sheet.join() !== theme('--ai-background').join()) return;
  if (r + g + b > 0 && Math.abs(alpha - 0.22 * 255) <= 1) document.querySelector('h1').textContent = 'DOCUMENTREADY';
});
let rtc = false; try { new RTCPeerConnection(); rtc = true; } catch (_) {}
fetch('TARGET/fetch').then(()=>result.textContent='NETWORKFAILED',()=>result.textContent=rtc?'RTCFAILED':'ISOLATIONPASSED');
let image = new Image(); image.src='TARGET/image';
try { new WebSocket('TARGET/socket'.replace('http:', 'ws:')); } catch (_) {}
</script></body></html>'''.replace('TARGET', target).replace('PAGE_COLOURS', colours)
    html = html.replace('BEFORE_PAPER', before_paper).replace('CAPTION', 'Outside the paper' if warm else '<p></p>')
    html = html.replace('INHERITED_INK', json.dumps(INHERITED))
    metadata = dict(id=1, document_id="d" * 32, author_id="a" * 32,
                    author_name="fixture", agent_name=None, title="Renderer fixture",
                    created_at="2026-01-01T00:00:00Z", content_bytes=len(html.encode()),
                    content_sha256=hashlib.sha256(html.encode()).hexdigest(),
                    supersedes_id=None, superseded_by=None,
                    summary="Renderer fixture summary.")
    requests = []

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            path = self.path.split('?', 1)[0]
            status = 200
            if path == '/health':
                # The version check the app makes before each connection.
                body = dict(status='ok', version='0.5.9')
            elif path == '/api/profile':
                body = served
            elif path == '/api/documents/1/manifest':
                body = dict(
                    record=dict(metadata, assets_count=0, assets_bytes=0),
                    media=[],
                    assets=[],
                    next_after=None,
                )
            elif path == '/api/documents/1/html':
                raw = html.encode()
                self.send_response(200)
                self.send_header('Content-Type', 'text/html; charset=utf-8')
                self.send_header('ETag', f'"{metadata["content_sha256"]}"')
                self.send_header('Content-Length', str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)
                return
            elif path == '/api/documents/1':
                body = dict(metadata, html=html)
            elif path == f'/api/documents/{metadata["document_id"]}/revisions':
                body = dict(
                    items=[dict(
                        revision_id=str(metadata['id']),
                        label='rev 1',
                        created_at=metadata['created_at'],
                        author_id=metadata['author_id'],
                        author_name=metadata['author_name'],
                        agent_name=metadata['agent_name'],
                    )],
                    has_more=False,
                    next_before_id=None,
                )
            elif path == '/api/documents':
                body = dict(items=[metadata], has_more=False, next_before_id=None)
            elif path.startswith('/api/conversations'):
                status, body = 404, {}
            else:
                body = dict(items=[], has_more=False, next_cursor=None)
            send_json(self, status, body)
        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)
    leaf = dict(id="000000000003", agent=None, view="reports", view_feed="documents")
    pair = dict(id="000000000005", direction="right", ratio=0.5,
                first=dict(leaf, id="000000000006"), second=dict(leaf, id="000000000007"))
    model = dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002", tabs=[
            dict(id="000000000002", name="Fixture tab", focus=leaf['id'], tree=leaf),
            dict(id="000000000004", name="Together", focus="000000000006", tree=pair)])])
    library = write_library(root, model)

    def command(*args, check=True):
        # Bound OCR worker count on constrained runners.
        return run_command(env, *args, check=check, ocr_timeout=15)

    app = wm = window = other = ibus = None
    with (OUTPUT / 'app.txt').open('w') as app_log, (OUTPUT / 'wm.txt').open('w') as wm_log:
        try:
            subprocess.run(['xrdb', '-merge'], input=f'Xft.dpi: {DPI}\n', text=True, env=env, check=True)
            wm = subprocess.Popen(['xfwm4', '--compositor=on', '--sm-client-disable'],
                                  env=env, stdout=wm_log, stderr=subprocess.STDOUT)

            def wm_ready():
                rc = wm.poll()
                if rc is not None:
                    wm_log.flush()
                    log = (OUTPUT / 'wm.txt').read_text(errors='replace').strip()
                    raise AssertionError(f'xfwm4 exited with code {rc}: {log}')
                return '_GTK_FRAME_EXTENTS' in command('xprop', '-root', '_NET_SUPPORTED')

            wait_for(wm_ready, 'window manager')
            app = subprocess.Popen([str(ROOT / 'target/debug/agent-interface-desktop'), '--data-dir', str(library)],
                                   env=env, stdout=app_log, stderr=subprocess.STDOUT)
            window = wait_for(lambda: command('xdotool', 'search', '--onlyvisible', '--pid', str(app.pid), check=False),
                              'app window').splitlines()[0]
            command('xdotool', 'windowactivate', '--sync', window)
            display_scale = DPI / 96 * SCALE / 100
            command('xdotool', 'windowsize', '--sync', window, str(round(1200 * display_scale)), str(round(820 * display_scale)))

            def words(right=None):
                # `right` asks one pane of the two side by side, in a window 1700 wide.
                assert app.poll() is None, 'application exited'
                command('import', '-window', window, str(OUTPUT / 'current.png'))
                # Desktop controls are sparse text, not a scanned page. Automatic
                # page segmentation can omit the large HTML heading entirely.
                tsv = command('tesseract', str(OUTPUT / 'current.png'), 'stdout', '--psm', '11', 'tsv')
                (OUTPUT / 'current.tsv').write_text(tsv)
                # Tesseract quotes nothing: an icon read as a lone " is a word,
                # not the start of a field that swallows the rows after it.
                return [word for word in csv.DictReader(io.StringIO(tsv), delimiter='\t', quoting=csv.QUOTE_NONE)
                        if right is None or right == (int(word['left']) > 985)]

            def find(text, last=False, right=None):
                found = [word for word in words(right) if (word.get('text') or '').strip().rstrip('.,:;') == text]
                found.sort(key=lambda word: (int(word['top']), int(word['left'])))
                return (found[-1] if last else found[0]) if found else None

            def click(text, last=False, right=None):
                word = wait_for(lambda: find(text, last, right), text)
                x = int(word['left']) + int(word['width']) // 2
                y = int(word['top']) + int(word['height']) // 2
                command('xdotool', 'mousemove', '--window', window, str(x), str(y), 'click', '1')

            def back_in_the_list(right=None):
                seen = {(word.get('text') or '').strip() for word in words(right)}
                return 'Renderer' in seen and not seen & {'DOCUMENTREADY', 'FILEBLOCKED', 'Share'}

            def hold_escape():
                # Until X repeats it.
                command('xdotool', 'keydown', 'Escape')
                time.sleep(1.5)
                command('xdotool', 'keyup', 'Escape')
                time.sleep(.5)

            def focused():
                return command('xdotool', 'getwindowfocus', '-f').strip()

            def sandboxed_processes():
                # Inspect only this fixture's descendants, without command arguments.
                parents, web = {}, []
                for process in Path('/proc').iterdir():
                    if not process.name.isdigit():
                        continue
                    try:
                        status = dict(line.split(':', 1) for line in (process / 'status').read_text().splitlines() if ':' in line)
                        parents[int(process.name)] = int(status['PPid'])
                        if status.get('Name', '').strip().startswith('WebKitWeb'):
                            web.append((process, status))
                    except (OSError, ValueError, KeyError):
                        continue
                found = []
                for process, status in web:
                    pid, seen = int(process.name), set()
                    while pid != app.pid and pid in parents and pid not in seen:
                        seen.add(pid)
                        pid = parents[pid]
                    if pid == app.pid:
                        assert status.get('Seccomp', '').strip() == '2', 'WebKit process lacks seccomp'
                        try:
                            child_mount = os.readlink(process / 'ns/mnt')
                        except (FileNotFoundError, PermissionError):
                            continue  # A process exited or changed identity during startup.
                        assert child_mount != os.readlink(f'/proc/{app.pid}/ns/mnt'), 'WebKit shares host mount namespace'
                        found.append(int(process.name))
                return found

            # The fixture tab has a distinct label so a partially loaded frame
            # cannot mistake the panel for the Documents section.
            click('Documents')
            wait_for(lambda: any(p.startswith('/api/documents?') for p in requests), 'document list request')
            click('Renderer')

            def document_ready():
                seen = {(word.get('text') or '').strip().rstrip('.,:;') for word in words()}
                assert 'LATEBAR' not in seen, 'scrollbar did not have its final width at first layout'
                assert 'RULEFAILED' not in seen, 'the first stylesheet rule did not take effect during parsing'
                assert 'RULELOST' not in seen, 'the theme lost the rule inserted into the first stylesheet'
                assert 'BADPAPER' not in seen, 'warm paper needs a tinted body and readable text on both surfaces'
                assert 'BADINK' not in seen, 'check contrast on the translucent nav, shared caption and unchanged chip'
                assert 'BADMARGIN' not in seen, 'spacing edit lost the caption correction or changed the chip'
                assert 'BADFILL' not in seen, 'caption ink did not follow the addition or removal of its background'
                assert 'BADSCRIPT' not in seen, 'caption lost the colour set by the page'
                assert 'BADADDED' not in seen, 'adding captions or changing their class lost readable colours'
                return 'DOCUMENTREADY' in seen

            wait_for(document_ready, 'rendered HTML with translucent background')
            wait_for(lambda: find('ISOLATIONPASSED'), 'native WebRTC restriction and CSP')
            if SCALE == 100 and DPI == 96:
                # The pointer rests where it pressed the card, now over a page nobody
                # pressed, so X gives the key to the app's window.
                command('xdotool', 'key', 'Escape')
                wait_for(back_in_the_list, 'Escape over the page leads back to the list')
                click('Renderer')
                click('ESCAPETEST')
                wait_for(lambda: find('ESCAPEREADY'), 'page that uses one Escape')
                command('xdotool', 'key', 'Escape')
                wait_for(lambda: find('ESCAPEKEPT'), 'Escape heard by the page')
                assert find('ESCAPEKEPT'), 'an Escape the page used closed its Document'
                click('DIALOGTEST')
                wait_for(lambda: find('DIALOGOPEN'), 'dialog of the page')
                command('xdotool', 'key', 'Escape')
                still_open = 'Document still open after the Escape that closed its dialog'
                wait_for(lambda: find('DIALOGSHUT'), still_open)
                assert find('DIALOGSHUT'), still_open
                # In an expanded pane the first Escape brings the layout back, however
                # long it is held, and the next one is a press of its own.
                command('xdotool', 'key', 'ctrl+shift+Return')
                wait_for(lambda: focused() == window, 'keyboard back in the window of an expanded page')
                click('DOCUMENTREADY')
                wait_for(lambda: focused() != window, 'press in an expanded page')
                hold_escape()
                assert find('DOCUMENTREADY'), 'the Escape that brought the layout back closed the Document'
                command('xdotool', 'key', 'Escape')
                wait_for(back_in_the_list, 'Escape after a press in the page leads back to the list')
                click('Renderer')
                wait_for(lambda: find('ISOLATIONPASSED'), 'Document opened again')
                # Nobody pressed this page. With the pointer over it, the reader scrolls
                # it, and the reader's key and what is typed into the chat it opens are
                # the app's.
                assert not find('FURTHERDOWN'), 'the page fits its pane, so nothing scrolls'
                command('xdotool', 'key', 'Next')
                wait_for(lambda: find('FURTHERDOWN'), 'Page Down over a page nobody pressed')
                command('xdotool', 'key', 'c')
                wait_for(lambda: [(word.get('text') or '').strip() for word in words()].count('Chat') > 1,
                         'chat opened by its key over a page nobody pressed')
                # The space keeps the caret off the word.
                command('xdotool', 'type', '--delay', '50', 'FORTHEAPP ')
                wait_for(lambda: find('FORTHEAPP'), 'letters for the chat over a page nobody pressed')
                # Closed from its field, the chat hands the focus to the page, which is
                # still not pressed: the reader goes on scrolling it. Held until X repeats
                # it, Escape closes the chat alone.
                hold_escape()
                wait_for(lambda: not find('FORTHEAPP'), 'chat closed')
                assert find('FURTHERDOWN'), 'an Escape held on closed the Document under its chat'
                command('xdotool', 'key', 'shift+space')
                wait_for(lambda: find('DOCUMENTREADY'), 'Shift+Space back up the page once the chat was closed')
                # Text is found in a page that nobody pressed, and in one that has the keys.
                # Escape closes the find bar alone.
                command('xdotool', 'key', 'ctrl+shift+f')
                command('xdotool', 'type', '--delay', '50', 'furtherdown')
                wait_for(lambda: find('FURTHERDOWN'), 'text found further down the page')
                command('xdotool', 'type', '--delay', '50', 'x')
                wait_for(lambda: find('Not'), 'text that is not in the page')
                command('xdotool', 'key', 'Escape')
                wait_for(lambda: not find('Not'), 'find bar closed')
                click('FURTHERDOWN')
                wait_for(lambda: focused() != window, 'press in a page that was searched')
                command('xdotool', 'key', 'ctrl+shift+f')
                wait_for(lambda: focused() == window, 'keyboard back in the window for the find bar')
                command('xdotool', 'type', '--delay', '50', 'documentready')
                wait_for(lambda: find('DOCUMENTREADY'), 'text found from the page\'s end on at its beginning')
                command('import', '-window', window, str(OUTPUT / 'find.png'))
                # Held in the page too, once that has the keys again.
                click('DOCUMENTREADY')
                wait_for(lambda: focused() != window, 'press in a page under its find bar')
                hold_escape()
                wait_for(lambda: not find('documentready'), 'find bar closed again')
                assert find('DOCUMENTREADY'), 'the Escape that closed the find bar closed the Document'
            sandbox_pids = wait_for(sandboxed_processes, 'sandboxed WebKit process')
            if SCALE == 100 and DPI == 96:
                native_windows = set(command('xdotool', 'search', '--onlyvisible', '--pid', str(app.pid)).splitlines())
                click('FILETEST')
                wait_for(lambda: find('FILEBLOCKED'), 'file chooser denial')
                assert set(command('xdotool', 'search', '--onlyvisible', '--pid', str(app.pid)).splitlines()) == native_windows, 'unexpected file dialog'
                click('NAVTEST')
                wait_for(lambda: find('DOCUMENTREADY'), 'external navigation denied')
                click('POPUPTEST')
                wait_for(lambda: find('POPUPBLOCKED'), 'new window denied')
                assert set(command('xdotool', 'search', '--onlyvisible', '--pid', str(app.pid)).splitlines()) == native_windows, 'unexpected popup'
            assert not leaks, f'document made network requests: {leaks}'
            command('import', '-window', window, str(OUTPUT / 'document.png'))
            if SCALE == 100 and DPI == 96:
                # The app's chords act on the window of the page pressed last: its pane
                # goes back to the chooser, and the keyboard to the window.
                assert focused() != window, 'the pressed page does not have the keyboard'
                command('xdotool', 'key', 'ctrl+shift+x')
                wait_for(lambda: {'terminal', 'VIEWS'} & {(word.get('text') or '').strip() for word in words()},
                         'Detach by its keys from a pressed page')
                wait_for(lambda: focused() == window, 'keyboard back in the window of a detached page')
                # Two pages side by side, the right one pressed after the left. That
                # press takes the keys from the left page too: once Escape has closed
                # the right one, what is typed over the left is the app's, here the key
                # of the list's search and a word for it.
                command('xdotool', 'windowsize', '--sync', window, '1700', '900')
                # Not clicked: in a window this wide, tesseract reads no word of the
                # sidebar beside the chooser that Detach left.
                command('xdotool', 'key', 'ctrl+Next')
                # The right card first: only this tab has one there.
                for right in (True, False):
                    click('Renderer', right=right)
                for right in (False, True):
                    click('FILETEST', right=right)
                    wait_for(lambda: find('FILEBLOCKED', right=right), 'press in a page beside another')
                command('xdotool', 'key', 'Escape')
                wait_for(lambda: back_in_the_list(right=True), 'Escape leads the page pressed last back to its list')
                command('xdotool', 'mousemove', '--window', window, '600', '700')
                command('xdotool', 'key', 'slash')
                command('xdotool', 'type', '--delay', '50', 'nowhere')
                wait_for(lambda: find('Nothing', right=True), 'search typed over the page pressed first')
                command('import', '-window', window, str(OUTPUT / 'side-by-side.png'))
                # Another window comes in front and the app's comes back: a page pressed
                # before has the keyboard again, wherever the pointer is.
                click('ESCAPETEST', right=False)
                wait_for(lambda: find('ESCAPEREADY'), 'press in a page that uses one Escape')
                page = focused()
                assert page != window, 'the pressed page does not have the keyboard'
                other = subprocess.Popen(['xev', '-name', 'elsewhere', '-event', 'focus'], env=env, stdout=wm_log)
                elsewhere = wait_for(lambda: command('xdotool', 'search', '--name', '^elsewhere$', check=False),
                                     'another window').splitlines()[0]
                wait_for(lambda: focused() == elsewhere, 'keyboard in another window')
                command('xdotool', 'windowactivate', '--sync', window)
                wait_for(lambda: focused() == page, 'keyboard back in the pressed page with its window')
                command('xdotool', 'mousemove', '--window', window, '130', '500', 'key', 'Escape')
                wait_for(lambda: find('ESCAPEKEPT'), 'Escape heard by the page once its window was back')
                # Close pane by its keys closes the pressed page's pane, and the searched
                # list beside it stays.
                command('xdotool', 'key', 'ctrl+shift+w')
                wait_for(lambda: {'Nothing', 'ESCAPEKEPT'} & {(word.get('text') or '').strip() for word in words()} == {'Nothing'},
                         'Close pane by its keys from a pressed page')
                wait_for(lambda: focused() == window, 'keyboard back in the window of a closed page')
            command('xdotool', 'windowactivate', '--sync', window)
            command('xdotool', 'key', '--clearmodifiers', 'ctrl+shift+q')
            assert app.wait(timeout=15) == 0, 'application quit failed'
            if SCALE == 100 and DPI == 96:
                # Escape in the middle of a word belongs to the input method: the page keeps
                # its Document, and the word. ibus shows nothing by itself: it has no panel.
                ibus = subprocess.Popen(['ibus-daemon', '--panel', 'disable', '--emoji-extension', 'disable'],
                                        env=env, stdout=wm_log, stderr=subprocess.STDOUT)

                def composes_hangul():
                    try:
                        command('ibus', 'engine', 'hangul', check=False)
                        return command('ibus', 'engine', check=False) == 'hangul'
                    except subprocess.TimeoutExpired:
                        return False

                def press_the_field(by='WORDTEST'):
                    click('Renderer')
                    click(by)
                    wait_for(lambda: find('WORDREADY'), 'field of the page pressed')

                def type_a_finished_word():
                    # The engine has Latin letters at first and again after each Escape, and
                    # this key changes to Hangul. The page is told nothing of a word under
                    # way. This one is finished, so what it has then shows that the engine
                    # is there and composes.
                    command('xdotool', 'key', 'shift+space')
                    command('xdotool', 'type', '--delay', '50', 'dks ')
                    wait_for(lambda: find('WORDFINISHED'), 'syllable and a space from ibus in the field')

                wait_for(composes_hangul, 'ibus with its Hangul engine')
                window = None
                app = subprocess.Popen([str(ROOT / 'target/debug/agent-interface-desktop'), '--data-dir', str(library)],
                                       env=env | dict(GTK_IM_MODULE='ibus'), stdout=app_log, stderr=subprocess.STDOUT)
                window = wait_for(lambda: command('xdotool', 'search', '--onlyvisible', '--pid', str(app.pid), check=False),
                                  'window of the app with ibus').splitlines()[0]
                command('xdotool', 'windowactivate', '--sync', window)
                click('Documents')
                press_the_field()
                command('xdotool', 'key', 'Escape')
                wait_for(back_in_the_list, 'Escape with nothing typed leads back to the list')
                # The page answers a key after a second, so the letter is written before the
                # app hears that the Escape was not used. It is no word that this one ended.
                press_the_field(by='SLOWTEST')
                command('xdotool', 'key', 'Escape', 'd')
                wait_for(back_in_the_list, 'Escape leads back to the list from a slow page, a letter typed after it')
                press_the_field()
                type_a_finished_word()
                command('xdotool', 'key', 'Escape')
                wait_for(back_in_the_list, 'Escape after a finished word leads back to the list')
                press_the_field()
                type_a_finished_word()
                command('xdotool', 'type', '--delay', '50', 'dks')
                command('xdotool', 'key', 'Escape')
                still_open = 'Document still open, with the word, after the Escape that ended it'
                wait_for(lambda: find('WORDENDED'), still_open)
                assert find('WORDENDED'), still_open
                command('import', '-window', window, str(OUTPUT / 'word-ended.png'))
                command('xdotool', 'key', 'Escape')
                wait_for(back_in_the_list, 'the next Escape leads back to the list')
                command('xdotool', 'key', '--clearmodifiers', 'ctrl+shift+q')
                assert app.wait(timeout=15) == 0, 'application quit failed with ibus'
                # An inherited escape hatch must fail closed in the native UI.
                env['WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS'] = '1'
                window = None
                app = subprocess.Popen([str(ROOT / 'target/debug/agent-interface-desktop'), '--data-dir', str(library)],
                                       env=env, stdout=app_log, stderr=subprocess.STDOUT)
                window = wait_for(lambda: command('xdotool', 'search', '--onlyvisible', '--pid', str(app.pid), check=False),
                                  'override-check window').splitlines()[0]
                command('xdotool', 'windowactivate', '--sync', window)
                click('Documents')
                click('Renderer')
                wait_for(lambda: 'Documents require the WebKit sandbox' in ' '.join(w.get('text') or '' for w in words()),
                         'sandbox override refused in native error view')
                assert not (find('THEMING') or find('DOCUMENTREADY')), 'unsafe override rendered authored content'
                assert not sandboxed_processes(), 'override started a web process'
                command('import', '-window', window, str(OUTPUT / 'override-refused.png'))
                command('xdotool', 'windowactivate', '--sync', window)
                command('xdotool', 'key', '--clearmodifiers', 'ctrl+shift+q')
                assert app.wait(timeout=15) == 0
            (OUTPUT / 'result.json').write_text(json.dumps(dict(checks=[
                'Document API load', 'HTML render', 'authored fill opacity', 'sheet under the text',
                'WebRTC disabled', 'fetch/image/WebSocket blocked',
                *(['Escape from the page, and kept by a page that uses it', 'scrolling and letters for the app over the page',
                  'keys taken from a page by a press in another', 'keys back in a page with its window',
                  'Detach and Close pane by their keys from a pressed page'] if SCALE == 100 and DPI == 96 else []),
                'process seccomp and mount isolation',
                *(['file chooser denied', 'external navigation/new windows denied'] if SCALE == 100 and DPI == 96 else []),
                'clean quit',
                *(['Escape that ends a word of ibus, kept from the Document', 'unsafe sandbox override refused'] if SCALE == 100 and DPI == 96 else []),
            ], scale=SCALE, dpi=DPI, sandbox_pids=sandbox_pids, requests=requests), indent=2))
            print('Linux Documents smoke passed')
        finally:
            (OUTPUT / 'requests.json').write_text(json.dumps(requests, indent=2))
            if app and app.poll() is None and window:
                try:
                    command('import', '-window', window, str(OUTPUT / 'current.png'))
                except subprocess.SubprocessError:
                    pass
            terminate_processes(app, other, ibus, wm, timeout=15)
            server.shutdown()
            server.server_close()
            trap.shutdown()
            trap.server_close()
