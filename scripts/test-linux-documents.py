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
import re
from pathlib import Path
import shlex
import socketserver
import sqlite3
import subprocess
import tempfile
import threading
import time
import tomllib

from accepted_terms import accepted_terms

ROOT = Path(__file__).resolve().parents[1]
SCALE = int(os.environ.get("DOCUMENT_TEST_SCALE", "100"))
DPI = int(os.environ.get("DOCUMENT_TEST_DPI", "96"))
assert SCALE in (100, 150) and DPI in (96, 144, 192)
OUTPUT = ROOT / "target/linux-documents-smoke" / f"{SCALE}-{DPI}"
TOKENS = tomllib.loads((ROOT / "crates/app/assets/design/tokens.toml").read_text())
OUTPUT.mkdir(parents=True, exist_ok=True)


def wait_for(check, label):
    deadline = time.monotonic() + 40
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(0.3)
    raise AssertionError(f"Timed out: {label}")


with tempfile.TemporaryDirectory(prefix="document-smoke-") as directory:
    root = Path(directory)
    env = {k: v for k, v in os.environ.items()
           if k != "TMUX" and not k.startswith(("BACKBONE_", "AGENT_INTERFACE_"))}
    env.pop("WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS", None)
    # The app's interactive login shell reads a file ENV or BASH_ENV names
    # after .profile, which could put another `backbone` first again.
    env.pop("ENV", None)
    env.pop("BASH_ENV", None)
    env.update(HOME=str(root), XDG_CONFIG_HOME=str(root / "config"),
               XDG_DATA_HOME=str(root / "data"), XDG_STATE_HOME=str(root / "state"),
               TMUX_TMPDIR=str(root / "tmux"), LIBGL_ALWAYS_SOFTWARE="1")
    (root / "tmux").mkdir(mode=0o700)
    settings = root / "config/agent-interface"
    settings.mkdir(parents=True)
    (settings / "settings.toml").write_text(f'interface_size = {SCALE}\n[setup]\nintro_seen = true\ndone = true\n' + accepted_terms())
    # A stand-in for the Rust service: a `backbone` command that lists one
    # served profile, whose private socket below answers the reads.
    provider = root / "backbone"
    profile = provider / "profiles/0a1b2c3d4e5f"
    profile.mkdir(mode=0o700, parents=True)
    served = dict(protocol_version=2, profile_id="0a1b2c3d4e5f",
                  instance_id="0190c3a2c1107a3b8c9d0e1f2a3b4c5d", machine=dict(id="5f2c9e0d1b7a4e38"))
    entry = dict(served, state="serving", display_name="Work", home=True,
                 socket=str(profile / "api.sock"), tmux_socket=str(root / "tmux/profile.sock"),
                 credential_reference=dict(type="socket"))
    commands = root / ".local/bin"
    commands.mkdir(parents=True)
    # It answers only the exact commands the app runs. The replies hold
    # temporary paths, so each is quoted as one shell word.
    listed = shlex.quote(json.dumps(dict(profiles=[entry])))
    shown = shlex.quote(json.dumps(entry))
    # Each argument is checked on its own, so one argument holding spaces
    # does not pass for several.
    (commands / "backbone").write_text(
        '#!/bin/sh\n'
        'if [ "$#" -eq 3 ] && [ "$1" = profiles ] && [ "$2" = list ] && [ "$3" = --json ]; then\n'
        f"    printf '%s' {listed}; exit 0\n"
        'fi\n'
        'if [ "$#" -eq 5 ] && [ "$1" = profiles ] && [ "$2" = show ] && [ "$3" = --json ] '
        f'&& [ "$4" = -- ] && [ "$5" = {served["profile_id"]} ]; then\n'
        f"    printf '%s' {shown}; exit 0\n"
        'fi\n'
        'exit 2\n')
    (commands / "backbone").chmod(0o755)
    # The app asks a login shell, then PATH, for `backbone`: this fixture must
    # come first in both, whatever the runner has installed.
    env.update(SHELL="/bin/sh", PATH=f"{commands}:{env.get('PATH', '')}")
    (root / ".profile").write_text(f'PATH={shlex.quote(str(commands))}:"$PATH"\nexport PATH\n')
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
    html = '''<!doctype html><html><head><meta charset="utf-8"><style id="agent-interface-theme" media="print"></style><style>
body { font: 24px sans-serif; padding: 24px; } button,input {font:inherit;margin:12px;}
button,input { border: 0; padding: 8px; }
details,summary { display: none; }
</style></head><body><h1>DOCUMENTREADY</h1><p id="result">WAITING</p>
<button id="action" onclick="if(this.textContent==='CLICKPASSED')setTimeout(()=>window.ipc.postMessage('focus'),500);this.textContent=!screenThemeApplied()?'THEMEMISSING':jsonTreeWorks()?'CLICKPASSED':'TREEFAILED'">INTERACT</button>
<input aria-label="Input" placeholder="TYPEHERE" onfocus="document.getElementById('typed').textContent='FOCUSED'" oninput="document.getElementById('typed').textContent=this.value"><input id="file" type="file" hidden>
<button onclick="document.getElementById('file').click();this.textContent='FILEBLOCKED'">FILETEST</button>
<p id="typed">INPUTWAITING</p>
<p><a href="TARGET/navigation">NAVTEST</a> <button onclick="window.open('TARGET/popup');this.textContent='POPUPBLOCKED'">POPUPTEST</button></p>
<svg width="100" height="60"><rect width="100" height="60" fill="#3498db"/></svg>
<canvas id="chart" width="100" height="60"></canvas>
<pre data-backbone-json="1">{"items":[[3]]}</pre>
<script>
function jsonTreeWorks() {
    const leaf = document.querySelector('pre .ai-json details[open] > details[open] > details:not([open])');
    if (!leaf || leaf.firstElementChild.textContent !== '[1]') return false;
    const height = leaf.offsetHeight;
    leaf.firstElementChild.click();
    const expanded = leaf.open && leaf.offsetHeight > height;
    leaf.firstElementChild.click();
    const number = leaf.querySelector('.ai-json-number');
    if (!number) return false;
    // Canvas serializes both the theme variable and the computed CSS colour alike.
    const ink = chart.getContext('2d');
    ink.fillStyle = getComputedStyle(number).getPropertyValue('--ai-violet').trim();
    const expected = ink.fillStyle;
    ink.fillStyle = getComputedStyle(number).color;
    return expanded && !leaf.open && expected === ink.fillStyle;
}
function screenThemeApplied() {
    const printStyle = document.querySelector('style#agent-interface-theme[media="print"]');
    return printStyle && !printStyle.textContent && getComputedStyle(document.documentElement).getPropertyValue('--ai-text').trim();
}
chart.getContext('2d').fillRect(0,0,80,50);
let rtc = false; try { new RTCPeerConnection(); rtc = true; } catch (_) {}
fetch('TARGET/fetch').then(()=>result.textContent='NETWORKFAILED',()=>result.textContent=rtc?'RTCFAILED':'ISOLATIONPASSED');
let image = new Image(); image.src='TARGET/image';
try { new WebSocket('TARGET/socket'.replace('http:', 'ws:')); } catch (_) {}
</script></body></html>'''.replace('TARGET', target)
    metadata = dict(id=1, document_id="d" * 32, author_id="a" * 32,
                    author_name="fixture", agent_name=None, title="Renderer fixture",
                    created_at="2026-01-01T00:00:00Z", content_bytes=len(html.encode()),
                    content_sha256=hashlib.sha256(html.encode()).hexdigest(),
                    supersedes_id=None, superseded_by=None)
    requests = []

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            path = self.path.split('?', 1)[0]
            status = 200
            if path == '/health':
                # The version check the app makes before each connection.
                body = dict(status='ok', version='0.2.0')
            elif path == '/api/profile':
                body = served
            elif path == '/api/documents/1':
                body = dict(metadata, html=html)
            elif path == '/api/documents':
                body = dict(items=[metadata], has_more=False, next_before_id=None)
            elif path.startswith('/api/conversations'):
                status, body = 404, {}
            else:
                body = dict(items=[], has_more=False, next_cursor=None)
            encoded = json.dumps(body).encode()
            self.send_response(status)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(encoded)))
            self.end_headers()
            self.wfile.write(encoded)
        def log_message(self, *_):
            pass

    class Server(socketserver.ThreadingUnixStreamServer):
        daemon_threads = True

    server = Server(str(profile / 'api.sock'), Provider)
    os.chmod(profile / 'api.sock', 0o600)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    library = root / 'library'
    library.mkdir()
    leaf = dict(id="000000000003", agent=None, view="reports")
    model = dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002", tabs=[
            dict(id="000000000002", name="Fixture tab", focus=leaf['id'], tree=leaf),
            dict(id="000000000004", name="Other tab", focus="000000000005",
                 tree=dict(id="000000000005", agent=None, view="reports"))]),
        dict(id="000000000006", name="Other workspace", profile_id=served["profile_id"], selected="000000000007", tabs=[
            dict(id="000000000007", name="Other workspace tab", focus="000000000008",
                 tree=dict(id="000000000008", agent=None, view="reports"))])])
    with sqlite3.connect(library / 'layouts.db') as db:
        db.execute('CREATE TABLE terminal_layout (id INTEGER PRIMARY KEY, value TEXT)')
        db.execute('INSERT INTO terminal_layout VALUES (1, ?)', (json.dumps(model),))

    def command(*args, check=True):
        # Match onboarding's bounded OCR worker count on constrained runners.
        # Leave the app, window manager, timeouts and assertions unchanged.
        command_env = {**env, "OMP_THREAD_LIMIT": "1"} if args[0] == "tesseract" else env
        return subprocess.run(args, env=command_env, text=True, capture_output=True,
                              timeout=15, check=check).stdout.strip()

    app = wm = window = None
    with (OUTPUT / 'app.txt').open('w') as app_log, (OUTPUT / 'wm.txt').open('w') as wm_log:
        try:
            subprocess.run(['xrdb', '-merge'], input=f'Xft.dpi: {DPI}\n', text=True, env=env, check=True)
            wm = subprocess.Popen(['xfwm4', '--compositor=on', '--sm-client-disable'],
                                  env=env, stdout=wm_log, stderr=subprocess.STDOUT)
            wait_for(lambda: '_GTK_FRAME_EXTENTS' in command('xprop', '-root', '_NET_SUPPORTED'), 'window manager')
            app = subprocess.Popen([str(ROOT / 'target/debug/agent-interface'), '--data-dir', str(library)],
                                   env=env, stdout=app_log, stderr=subprocess.STDOUT)
            window = wait_for(lambda: command('xdotool', 'search', '--onlyvisible', '--pid', str(app.pid), check=False),
                              'app window').splitlines()[0]
            command('xdotool', 'windowactivate', '--sync', window)
            display_scale = DPI / 96 * SCALE / 100
            command('xdotool', 'windowsize', '--sync', window, str(round(1200 * display_scale)), str(round(820 * display_scale)))

            def words():
                assert app.poll() is None, 'application exited'
                command('import', '-window', window, str(OUTPUT / 'current.png'))
                # Desktop controls are sparse text, not a scanned page. Automatic
                # page segmentation can omit the large HTML heading entirely.
                tsv = command('tesseract', str(OUTPUT / 'current.png'), 'stdout', '--psm', '11', 'tsv')
                (OUTPUT / 'current.tsv').write_text(tsv)
                return list(csv.DictReader(io.StringIO(tsv), delimiter='\t'))

            def find(text, last=False):
                found = [word for word in words() if (word.get('text') or '').strip().rstrip('.,:;') == text]
                found.sort(key=lambda word: (int(word['top']), int(word['left'])))
                return (found[-1] if last else found[0]) if found else None

            def click(text, last=False):
                word = wait_for(lambda: find(text, last), text)
                x = int(word['left']) + int(word['width']) // 2
                y = int(word['top']) + int(word['height']) // 2
                command('xdotool', 'mousemove', '--window', window, str(x), str(y), 'click', '1')

            def app_windows():
                clients = re.findall(r'0x[0-9a-fA-F]+', command('xprop', '-root', '_NET_CLIENT_LIST'))
                return {str(int(w, 16)) for w in clients
                        if command('xprop', '-id', w, '_NET_WM_PID', check=False).endswith(f'= {app.pid}')}

            def all_app_windows():
                return set(command('xdotool', 'search', '--pid', str(app.pid), check=False).splitlines())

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
            # cannot mistake the sidebar/breadcrumb for the Documents section.
            click('Documents')
            wait_for(lambda: any(p.startswith('/api/documents?') for p in requests), 'document list request')
            native_xids = all_app_windows()
            click('Renderer')
            wait_for(lambda: find('DOCUMENTREADY'), 'rendered HTML')
            wait_for(lambda: find('ISOLATIONPASSED'), 'native WebRTC restriction and CSP')
            sandbox_pids = wait_for(sandboxed_processes, 'sandboxed WebKit process')
            heading = find('DOCUMENTREADY')
            toolbar = find('Documents')
            assert toolbar and int(heading['top']) > int(toolbar['top']) + int(toolbar['height']), 'webview overlaps native toolbar'
            click('INTERACT')
            wait_for(lambda: find('CLICKPASSED'), 'JavaScript button, reader theme and JSON tree disclosure')
            click('TYPEHERE')
            # Typing before WebKit has focused the field sends the keys
            # elsewhere, so wait for the field to report focus first.
            wait_for(lambda: find('FOCUSED'), 'HTML input focus')
            command('xdotool', 'type', '--clearmodifiers', 'INPUTPASSED')
            wait_for(lambda: find('INPUTPASSED'), 'HTML keyboard input')
            # Moving the pointer must not send subsequent typing back to the
            # native ancestor while the HTML input remains focused.
            command('xdotool', 'mousemove', '--window', window,
                    str(round(20 * display_scale)), str(round(400 * display_scale)))
            command('xdotool', 'type', '--clearmodifiers', 'RETAINED')
            wait_for(lambda: find('INPUTPASSEDRETAINED'), 'HTML keeps keyboard focus after pointer movement')
            assert command('xdotool', 'getwindowfocus', '-f') != window, 'HTML click did not focus the embedded child'
            # Click empty native sidebar space without hiding the document.
            command('xdotool', 'mousemove', '--window', window,
                    str(round(20 * display_scale)), str(round(400 * display_scale)), 'click', '1')
            wait_for(lambda: command('xdotool', 'getwindowfocus', '-f') == window, 'native click restores X input focus')
            assert find('DOCUMENTREADY'), 'native focus check must keep the document mapped'
            click('CLICKPASSED')
            command('xdotool', 'key', '--clearmodifiers', 'ctrl+shift+k')
            wait_for(lambda: find('Settings'), 'app shortcut from HTML input')
            assert not find('DOCUMENTREADY'), 'webview must hide beneath native overlay'
            # A delayed page click notification must not steal the search field's
            # focus after the native overlay opens. The second button click queues it.
            time.sleep(2)
            command('xdotool', 'key', 'Escape')
            wait_for(lambda: find('CLICKPASSED'), 'page restored after native overlay')
            native_windows = set(command('xdotool', 'search', '--onlyvisible', '--pid', str(app.pid)).splitlines())
            click('FILETEST')
            wait_for(lambda: find('FILEBLOCKED'), 'file chooser denial')
            assert set(command('xdotool', 'search', '--onlyvisible', '--pid', str(app.pid)).splitlines()) == native_windows, 'unexpected file dialog'
            click('NAVTEST')
            wait_for(lambda: find('DOCUMENTREADY'), 'external navigation denied')
            click('POPUPTEST')
            wait_for(lambda: find('POPUPBLOCKED'), 'new window denied')
            assert set(command('xdotool', 'search', '--onlyvisible', '--pid', str(app.pid)).splitlines()) == native_windows, 'unexpected popup'
            command('import', '-window', window, str(OUTPUT / 'document.png'))
            # The web view stops short of the focused pane's rounded bottom
            # corners: it ends at least a pane radius above the pane's bottom
            # edge, over the card's own surface. Keep both corners for a
            # reader to look at.
            def geometry(xid):
                shell = dict(line.split('=', 1) for line in
                             command('xdotool', 'getwindowgeometry', '--shell', xid).splitlines() if '=' in line)
                return tuple(int(shell[key]) for key in ('X', 'Y', 'WIDTH', 'HEIGHT'))
            wx, wy, _, _ = geometry(window)
            views = [geometry(xid) for xid in all_app_windows() - native_xids]
            vx, vy, vw, vh = max(views, key=lambda view: view[2] * view[3])
            # The native interface is drawn at the interface size this run
            # sets, whatever the display's DPI, which only WebKit follows.
            # First check the native layout is at that scale: the web view
            # starts the panel, the gap and the card's border in from the
            # window's left edge. Only then measure the inset in its pixels.
            interface_scale = SCALE / 100
            inset = TOKENS['size']['panel_width'] + TOKENS['size']['pane_gap'] + TOKENS['size']['hairline']
            expected_left = inset * interface_scale
            assert abs((vx - wx) - expected_left) <= 2, (
                f'the web view starts {vx - wx} px from the window\'s left edge, '
                f'not {expected_left:.0f} px as the interface at scale {interface_scale} places it')
            radius = round(TOKENS['radius']['pane'] * interface_scale)
            hairline = max(1, round(TOKENS['size']['hairline'] * interface_scale))
            # Down the middle of the view from its bottom edge: the strip
            # of one colour is the card's surface, which ends at its border.
            bottom = vy - wy + vh
            column = command('convert', str(OUTPUT / 'document.png'), '-crop',
                             f'1x{4 * radius}+{vx - wx + vw // 2}+{bottom}', 'txt:-')
            colours = [tuple(int(hex_[i:i + 2], 16) for i in (0, 2, 4))
                       for hex_ in re.findall(r'#([0-9A-Fa-f]{6})', column)]
            strip = next((row for row, colour in enumerate(colours)
                          if sum(abs(a - b) for a, b in zip(colour, colours[0])) > 24), len(colours))
            assert strip < len(colours), (
                f'no pane border within {len(colours)} px under the web view')
            assert strip + hairline >= radius - 1, (
                f'the web view ends {strip + hairline} px above its pane\'s bottom, under one radius '
                f'({radius} px at interface scale {interface_scale})')
            for side, left in (('left', vx - wx - radius), ('right', vx - wx + vw - 3 * radius)):
                command('convert', str(OUTPUT / 'document.png'), '-crop',
                        f'{4 * radius}x{4 * radius}+{max(left, 0)}+{vy - wy + vh - 2 * radius}',
                        str(OUTPUT / f'document-corner-{side}.png'))
            command('xdotool', 'windowsize', '--sync', window, str(round(1100 * display_scale)), str(round(760 * display_scale)))
            wait_for(lambda: find('CLICKPASSED'), 'state retained across resize')
            if SCALE == 100 and DPI == 96:
                for chord, restore in (
                    ('ctrl+Page_Down', 'alt+1'), ('ctrl+Page_Up', 'alt+1'),
                    ('alt+2', 'alt+1'), ('ctrl+alt+2', 'ctrl+alt+1'),
                    ('ctrl+shift+Page_Down', 'ctrl+alt+1'),
                    ('ctrl+shift+Page_Up', 'ctrl+alt+1'),
                ):
                    click('DOCUMENTREADY')
                    command('xdotool', 'key', '--clearmodifiers', chord)
                    wait_for(lambda: not find('DOCUMENTREADY'), f'{chord} leaves Document pane')
                    command('xdotool', 'key', '--clearmodifiers', restore)
                    wait_for(lambda: find('DOCUMENTREADY'), f'{restore} restores Document pane')
            assert not leaks, f'document made network requests: {leaks}'
            command('import', '-window', window, str(OUTPUT / 'resized.png'))
            click('Documents')
            wait_for(lambda: find('Renderer'), 'return to document shelf')
            assert not find('DOCUMENTREADY'), 'closed document view still visible'
            wait_for(lambda: all_app_windows() <= native_xids, 'document X windows destroyed')
            # Close a live child view's parent while another app window remains.
            click('Renderer')
            wait_for(lambda: find('DOCUMENTREADY'), 'document reopened')
            click('TYPEHERE')
            before = app_windows()
            command('xdotool', 'key', '--clearmodifiers', 'ctrl+shift+n')
            second = wait_for(lambda: app_windows() - before, 'new window shortcut from HTML').pop()
            command('xdotool', 'windowactivate', '--sync', window)
            command('xdotool', 'key', '--clearmodifiers', 'alt+F4')
            wait_for(lambda: window not in app_windows(), 'document parent window closed')
            time.sleep(1)
            assert app.poll() is None and second in app_windows(), 'closing a Document killed the other window'
            command('xdotool', 'windowactivate', '--sync', second)
            command('xdotool', 'key', '--clearmodifiers', 'ctrl+shift+q')
            assert app.wait(timeout=15) == 0, 'application quit failed'
            # An inherited escape hatch must fail closed in the native UI.
            env['WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS'] = '1'
            app = subprocess.Popen([str(ROOT / 'target/debug/agent-interface'), '--data-dir', str(library)],
                                   env=env, stdout=app_log, stderr=subprocess.STDOUT)
            window = wait_for(lambda: command('xdotool', 'search', '--onlyvisible', '--pid', str(app.pid), check=False),
                              'override-check window').splitlines()[0]
            command('xdotool', 'windowactivate', '--sync', window)
            click('Documents')
            click('Renderer')
            wait_for(lambda: 'Documents require the WebKit sandbox' in ' '.join(w.get('text') or '' for w in words()),
                     'sandbox override refused in native error view')
            assert not find('DOCUMENTREADY'), 'unsafe override rendered authored content'
            assert not sandboxed_processes(), 'override started a web process'
            command('import', '-window', window, str(OUTPUT / 'override-refused.png'))
            command('xdotool', 'key', '--clearmodifiers', 'ctrl+shift+q')
            assert app.wait(timeout=15) == 0
            (OUTPUT / 'result.json').write_text(json.dumps(dict(checks=[
                'Document API load', 'HTML render', 'inline script', 'HTML input', 'app shortcut from HTML',
                'HTML keeps focus after pointer movement', 'native click restores X input focus', 'document X windows destroyed',
                'overlay hides/restores view', 'late page focus preserves native overlay input',
                'return to shelf destroys view', 'file chooser denied',
                'WebRTC disabled', 'fetch/image/WebSocket blocked', 'external navigation/new windows denied', 'resize retains state', 'process seccomp and mount isolation', 'display DPI placement',
                *(['tab/workspace PageUp/PageDown and numbered navigation from HTML'] if SCALE == 100 and DPI == 96 else []),
                'fixed new-window shortcut from HTML', 'parent close preserves second window', 'clean quit', 'unsafe sandbox override refused'],
                scale=SCALE, dpi=DPI, sandbox_pids=sandbox_pids, requests=requests), indent=2))
            print('Linux Documents smoke passed')
        finally:
            (OUTPUT / 'requests.json').write_text(json.dumps(requests, indent=2))
            if app and app.poll() is None and window:
                try:
                    command('import', '-window', window, str(OUTPUT / 'current.png'))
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
            trap.shutdown()
            trap.server_close()
