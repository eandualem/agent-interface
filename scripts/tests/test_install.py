"""Exercise installer transactions with inert payloads in private homes."""

import hashlib
import http.server
import io
import json
import re
import shlex
import shutil
import socket
import sys
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[2]
INSTALL = ROOT / "install.sh"
APP_ID = "io.github.eandualem.agent-interface"
CORE_FIXTURE = []
LINKED = ("libxcb.so.1", "libxkbcommon.so.0", "libxkbcommon-x11.so.0", "libwebkit2gtk-4.1.so.0")


def core_fixture():
    """The app's Core installer commands with a test release key, built once."""
    if not CORE_FIXTURE:
        build = subprocess.run(
            ["cargo", "build", "--locked", "-p", "agent-interface-install", "--example", "core-fixture",
             "--message-format=json-render-diagnostics"],
            cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True)
        for line in build.stdout.splitlines():
            message = json.loads(line)
            if message.get("reason") == "compiler-artifact" and message["target"]["name"] == "core-fixture":
                CORE_FIXTURE.append(message["executable"])
    return CORE_FIXTURE[0]


class InstallTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.home = self.root / 'test home $user% "name"'
        self.home.mkdir()
        self.tools = self.root / "tools"
        self.tools.mkdir()
        self.command("uname", 'case "$1" in -s) echo Linux;; -m) echo x86_64;; esac')
        self.command("getconf", "echo glibc 2.39")
        self.env = dict(os.environ, HOME=str(self.home), PATH=str(self.tools) + os.pathsep + os.environ["PATH"])
        self.env.pop("XDG_DATA_HOME", None)
        self.env.pop("XDG_CONFIG_HOME", None)
        self.env.pop("WSL_DISTRO_NAME", None)
        self.env.pop("LD_LIBRARY_PATH", None)
        self.env.pop("AGENT_INTERFACE_CORE_DIR", None)
        self.env.pop("AGENT_INTERFACE_CORE_DATA_DIR", None)
        # Ordinary fixtures must never inspect or configure the host's sandbox
        # policy. Sandbox cases opt into their own redirected paths below.
        self.installer = self.root / "install.sh"
        self.installer.write_text(INSTALL.read_text().replace(
            "/proc/sys/kernel/apparmor_restrict_unprivileged_userns",
            str(self.root / "no-host-userns-policy")))
        self.command("sudo", "exit 99")
        self.command("apt-get", "exit 99")
        self.command("apparmor_parser", "exit 99")
        self.libraries(*LINKED)
        self.destination = self.home / ".local/lib/agent-interface"
        self.desktop_bin = self.destination / "bin/agent-interface-desktop"
        self.launcher = self.home / f".local/share/applications/{APP_ID}.desktop"

    def command(self, name, body):
        path = self.tools / name
        path.write_text("#!/bin/sh\n" + body + "\n")
        path.chmod(0o755)

    def libraries(self, *names, abi="libc6,x86-64"):
        """The loader's cache holds these, whatever this computer has."""
        lines = "".join(f"\t{name} ({abi}) => /usr/lib/{name}\n" for name in names)
        self.command("ldconfig", f"cat <<'EOF'\n{len(names)} libs found in cache `/etc/ld.so.cache'\n{lines}EOF")

    def package(self, version="0.0.0", target="x86_64-unknown-linux-gnu", extra=None):
        archive = self.root / "app.tar.gz"
        mac = target.endswith("apple-darwin")
        name = "agent-interface-desktop"
        root = "Agent Interface.app/Contents" if mac else "agent-interface"
        resources = root + "/Resources" if mac else root
        executable = root + ("/MacOS" if mac else "/bin") + "/" + name
        files = {resources + "/INSTALLER": APP_ID + "\n",
                 resources + "/TARGET": target + "\n",
                 # Without a fixture, the Core commands answer as a
                 # build with no release key does.
                 executable: "#!/bin/sh\n[ \"$1\" != core-install ] || {\n"
                             '    [ -z "${TEST_CORE_FIXTURE:-}" ] || exec "$TEST_CORE_FIXTURE" "$@"\n'
                             "    echo 'Agent Interface Core is not published yet.' >&2; exit 3\n}\n"
                             f"echo '{name} {version}'\n"}
        if not mac:
            files[root + "/agent-interface.png"] = "fixture icon"
        if extra:
            files.update(extra)
        with tarfile.open(archive, "w:gz") as tar:
            for name, text in files.items():
                info = tarfile.TarInfo(name)
                data = text.encode()
                info.size = len(data)
                info.mode = 0o755 if name == executable or name.endswith("/Helpers/tmux") else 0o644
                tar.addfile(info, io.BytesIO(data))
        archive.with_suffix(".gz.sha256").write_text(hashlib.sha256(archive.read_bytes()).hexdigest() + "  app.tar.gz\n")
        return archive

    def install(self, archive, success=True):
        args = ["--archive", str(archive)] if archive else []
        result = subprocess.run(["sh", str(self.installer), *args], env=self.env, capture_output=True,
                                text=True, timeout=60, start_new_session=True)
        self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
        return result


    def wsl(self):
        # Redirect the one system path into the fixture. sudo is always inert;
        # these tests never write system launchers or install real packages.
        self.system_apps = self.root / "system-applications"
        self.system_apps.mkdir()
        self.installer = self.root / "install.sh"
        self.installer.write_text(self.installer.read_text().replace(
            "/usr/share/applications", str(self.system_apps)))
        self.env.update(WSL_DISTRO_NAME="Ubuntu", DISPLAY=":0",
                        TEST_SYSTEM_ACTIONS=str(self.root / "system-actions"))
        self.command("dpkg-query", "exit 1")
        self.command("apt-get", "exit 99")
        self.command("sudo", '''
printf '%s\\n' "$*" >> "$TEST_SYSTEM_ACTIONS"
case "$1" in
    -v) exit 0;;
    apt-get)
        # With TEST_TICKS, the refresh ends once run_step has printed an update.
        if [ "$2" = update ] && [ -n "${TEST_TICKS:-}" ]; then
            i=0
            until [ -e "$TEST_TICKS.second" ]; do
                i=$((i + 1)); [ "$i" -le 400 ] || exit 98
                /bin/sleep 0.05
            done
        fi
        [ "$2" != update ] || exit "${TEST_APT_STATUS:-0}"
        exit 0;;
    install)
        if [ "${TEST_FAIL_SHORTCUT:-}" = yes ]; then exit 1; fi
        shift; exec /usr/bin/install "$@";;
    rm) shift; exec /bin/rm "$@";;
    *) exit 99;;
esac
''')
        return self.system_apps / f"{APP_ID}.desktop"

    def sandbox_fixture(self):
        policy = self.root / "apparmor"
        policy.mkdir()
        (policy / "profiles").write_text("")
        restriction = self.root / "restrict-userns"
        restriction.write_text("1\n")
        source = self.root / "distribution-policy"
        source.write_text("# inert distribution policy fixture\n")
        parser = self.tools / "apparmor_parser"
        self.command("apparmor_parser", 'exit "${TEST_PARSER_STATUS:-0}"')
        self.command("timeout", "exit 1")
        self.sandbox_profile = policy / "bwrap-userns-restrict"
        self.installer = self.root / "install-sandbox.sh"
        self.installer.write_text(INSTALL.read_text()
            .replace("/proc/sys/kernel/apparmor_restrict_unprivileged_userns", str(restriction))
            .replace("/sys/kernel/security/apparmor", str(policy))
            .replace("/etc/apparmor.d", str(policy))
            .replace("/usr/share/apparmor/extra-profiles/bwrap-userns-restrict", str(source))
            .replace("/usr/sbin/apparmor_parser", str(parser)))
        self.env["TEST_SYSTEM_ACTIONS"] = str(self.root / "sandbox-actions")
        self.command("sudo", """
printf '%s\\n' "$*" >> "$TEST_SYSTEM_ACTIONS"
[ "$1" != -v ] || exit "${TEST_SUDO_STATUS:-0}"
exec "$@"
""")
        return self.package()

    def test_distribution_sandbox_policy_is_loaded(self):
        self.install(self.sandbox_fixture())
        self.assertEqual(self.sandbox_profile.read_text(), "# inert distribution policy fixture\n")
        actions = Path(self.env["TEST_SYSTEM_ACTIONS"]).read_text()
        self.assertIn("apparmor_parser -r", actions)
        self.assertNotIn("sysctl", actions)

    def test_sandbox_custom_policy_is_preserved(self):
        archive = self.sandbox_fixture()
        self.sandbox_profile.write_text("custom policy\n")
        result = self.install(archive)
        self.assertEqual(self.sandbox_profile.read_text(), "custom policy\n")
        self.assertIn("Existing Bubblewrap policy preserved", result.stderr)
        self.assertTrue(self.destination.exists())

    def test_loaded_sandbox_policy_is_not_replaced(self):
        archive = self.sandbox_fixture()
        (self.sandbox_profile.parent / "profiles").write_text("bwrap (enforce)\n")
        result = self.install(archive)
        self.assertIn("Existing or unreadable sandbox policy preserved", result.stderr)
        self.assertFalse(self.sandbox_profile.exists())
        self.assertNotIn("apparmor_parser", Path(self.env["TEST_SYSTEM_ACTIONS"]).read_text())

    def test_sandbox_setup_without_sudo_still_installs_native_app(self):
        archive = self.sandbox_fixture()
        self.env["TEST_SUDO_STATUS"] = "1"
        result = self.install(archive)
        self.assertIn("native terminals and other views remain available", result.stderr)
        self.assertFalse(self.sandbox_profile.exists())
        self.assertTrue(self.destination.exists())

    def test_sandbox_parser_failure_does_not_persist_policy(self):
        archive = self.sandbox_fixture()
        self.env["TEST_PARSER_STATUS"] = "1"
        result = self.install(archive)
        self.assertIn("Could not load", result.stderr)
        self.assertFalse(self.sandbox_profile.exists())
        self.assertTrue(self.destination.exists())

    def test_restricted_user_namespaces_are_named_and_left_alone(self):
        note = "AppArmor restricts unprivileged user namespaces"
        result = self.install(self.sandbox_fixture())
        self.assertIn(note, result.stderr)
        # This installs the app alone: there is no Core to ask yet.
        self.assertNotIn("sandbox check", result.stderr)
        self.assertTrue(self.destination.exists())
        self.assertNotIn("sysctl", Path(self.env["TEST_SYSTEM_ACTIONS"]).read_text())
        # A copy of the person's own of the app is no Core, nor is a link to it,
        # even beside the marker of a Core that has gone.
        core = self.home / ".local/bin/agent-interface"
        core.parent.mkdir(exist_ok=True)
        core.write_bytes(self.desktop_bin.read_bytes())
        core.chmod(0o755)
        self.assertNotIn("sandbox check", self.install(self.package("0.0.1")).stderr)
        core.unlink()
        core.symlink_to(self.desktop_bin)
        marker = core.with_name(".agent-interface-core")
        marker.write_text("agent-interface core 1\nversion 0.0.1\n")
        self.assertNotIn("sandbox check", self.install(self.package("0.0.2")).stderr)
        core.unlink()
        core.write_text("#!/bin/sh\n")
        core.chmod(0o755)
        self.assertIn("sandbox check", self.install(self.package("0.0.3")).stderr)
        (self.root / "restrict-userns").write_text("0\n")
        self.assertNotIn(note, self.install(self.package("0.0.4")).stderr)

    def test_wsl_installs_runtime_and_registers_start_menu_entry(self):
        shortcut = self.wsl()
        self.libraries()  # the packages it installs bring them
        result = self.install(self.package())
        self.assertEqual(shortcut.read_bytes(), self.launcher.read_bytes())
        self.assertEqual(shortcut.stat().st_mode & 0o777, 0o644)
        self.assertIn("Windows Start", result.stdout)
        actions = (self.root / "system-actions").read_text()
        self.assertIn("apt-get update", actions)
        self.assertIn("apt-get install -y tmux git", actions)
        self.command("dpkg-query", "printf 'install ok installed'")
        (self.root / "system-actions").write_text("")
        self.install(self.package("0.0.1"))
        self.assertNotIn("apt-get", (self.root / "system-actions").read_text())

    def heartbeat_ticks(self):
        # run_step's first five-second tick passes at once. Its second tick
        # marks that the first update was printed; the package refresh ends
        # only then, so no wall-clock wait decides the outcome.
        self.env["TEST_TICKS"] = str(self.root / "tick")
        self.command("sleep", '''
if [ "$1" = 5 ] && [ -n "${TEST_TICKS:-}" ]; then
    if [ ! -e "$TEST_TICKS.first" ]; then : > "$TEST_TICKS.first"; exit 0; fi
    : > "$TEST_TICKS.second"
fi
exec /bin/sleep "$@"''')

    def test_slow_package_step_reports_elapsed_time_and_cleans_up_progress(self):
        self.wsl()
        self.heartbeat_ticks()
        result = self.install(self.package())
        step = "Refreshing Ubuntu package information"
        self.assertIn(f"{step}: still running (5s elapsed)", result.stderr)
        self.assertIn(f"{step}: done.", result.stderr)
        # install() has a bounded timeout: an orphan heartbeat would otherwise
        # retain its capture pipe indefinitely. It must emit no later updates.
        self.assertNotIn(f"{step}: still running", result.stderr.split(f"{step}: done.", 1)[1])

    def test_failed_package_step_reports_failure_and_cleans_up_progress(self):
        self.wsl()
        self.heartbeat_ticks()
        self.env["TEST_APT_STATUS"] = "1"
        result = self.install(self.package(), success=False)
        step = "Refreshing Ubuntu package information"
        self.assertIn(f"{step}: still running (5s elapsed)", result.stderr)
        self.assertIn(f"{step}: failed.", result.stderr)
        self.assertIn("Could not refresh Ubuntu package information.", result.stderr)
        self.assertNotIn(f"{step}: still running", result.stderr.split(f"{step}: failed.", 1)[1])

    def test_wsl_shortcut_failure_rolls_back_app(self):
        self.install(self.package("0.0.0"))
        before = self.launcher.read_bytes()
        shortcut = self.wsl()
        self.env["TEST_FAIL_SHORTCUT"] = "yes"
        self.install(self.package("0.0.1"), success=False)
        self.assertFalse(shortcut.exists())
        self.assertEqual(self.launcher.read_bytes(), before)
        self.assertEqual(subprocess.check_output([self.desktop_bin], text=True).strip(),
                         "agent-interface-desktop 0.0.0")

    def test_wsl_preserves_unowned_system_launcher(self):
        shortcut = self.wsl()
        shortcut.write_text("[Desktop Entry]\nName=Another installation\n")
        self.install(self.package(), success=False)
        self.assertEqual(shortcut.read_text(), "[Desktop Entry]\nName=Another installation\n")
        self.assertFalse((self.root / "system-actions").exists())

    def mock_download(self, archive, prefix="agent-interface"):
        self.env.update(TEST_ARCHIVE=str(archive), TEST_PREFIX=prefix,
                        TEST_DOWNLOADS=str(self.root / "downloads"))
        self.command("curl", '''
printf '%s\\n' "$*" >> "$TEST_DOWNLOADS.args"
url= output= write_status=false
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o) output=$2; shift 2;;
        --write-out) write_status=true; shift 2;;
        https://*) url=$1; shift;;
        *) shift;;
    esac
done
case "$url" in */releases/latest) printf 'https://github.com/eandualem/agent-interface/releases/tag/vfixture'; exit 0;; esac
name=${url##*/}
printf '%s\\n' "$name" >> "$TEST_DOWNLOADS"
case "$name" in
    "$TEST_PREFIX"-*.tar.gz) cp "$TEST_ARCHIVE" "$output";;
    "$TEST_PREFIX"-*.tar.gz.sha256) cp "$TEST_ARCHIVE.sha256" "$output";;
    *) exit 22;;
esac
if [ "$write_status" = true ]; then printf 200; fi
''')

    def test_download_installs_the_latest_release(self):
        self.mock_download(self.package("0.1.1"))
        self.install(None)
        self.assertEqual(subprocess.check_output([self.desktop_bin, "--version"], text=True).strip(), "agent-interface-desktop 0.1.1")
        self.assertIn(f"Icon={self.destination}/agent-interface.png\n", self.launcher.read_text())
        self.assertTrue((self.destination / "agent-interface.png").is_file())
        self.assertIn("StartupWMClass=io.github.eandualem.agent-interface\n", self.launcher.read_text())
        self.assertEqual((self.root / "downloads").read_text().splitlines(), [
            "agent-interface-x86_64-unknown-linux-gnu.tar.gz.sha256",
            "agent-interface-x86_64-unknown-linux-gnu.tar.gz"])
        requests = (self.root / "downloads.args").read_text().splitlines()
        self.assertIn("--progress-bar", requests[2])

    def test_missing_libraries_end_the_install_before_the_download(self):
        guide = re.findall(r"^```sh\n(sudo .*?)\n```", (ROOT / "docs/INSTALL.md").read_text(), re.M | re.S)
        documented = {block.split()[1]: " ".join(block.replace("\\\n", " ").split()) for block in guide}
        self.mock_download(self.package())
        self.libraries("libxcb.so.1", "libxkbcommon.so.0", "libwebkit2gtk-4.1.so.0")
        self.command("sudo", 'echo "$*" >> "$HOME/sudo"')
        (self.tools / "apt-get").unlink()
        self.without("apt-get", "dnf", "pacman")
        for manager, command in (("apt-get", "sudo apt update && " + documented["apt"]), ("dnf", documented["dnf"]),
                                 ("pacman", documented["pacman"]), (None, "docs/INSTALL.md#runtime-prerequisites")):
            with self.subTest(manager=manager):
                if manager:
                    self.command(manager, "exit 99")
                result = self.install(None, success=False)
                self.assertIn("needs: libxkbcommon-x11.so.0\n", result.stderr)
                self.assertIn(command + "\n", result.stderr)
                self.assertFalse((self.root / "downloads.args").exists())
                self.assertEqual(list(self.home.iterdir()), [])
                if manager:
                    (self.tools / manager).unlink()

    def test_libraries_for_another_architecture_do_not_count(self):
        archive = self.package(target="aarch64-unknown-linux-gnu")
        self.command("uname", 'case "$1" in -s) echo Linux;; -m) echo aarch64;; esac')
        self.libraries(*LINKED, abi="libc6,hard-float")
        self.assertIn("needs: " + " ".join(LINKED) + "\n", self.install(archive, success=False).stderr)
        self.libraries(*LINKED, abi="libc6,AArch64")
        self.install(archive)

    def test_where_the_loader_cannot_be_asked_the_app_itself_shows_it(self):
        self.command("ldconfig", "exit 1")
        self.install(self.package())
        self.libraries()
        self.env["LD_LIBRARY_PATH"] = "/opt/example/lib"
        self.install(self.package())

    def test_checksum_failure_does_not_change_installation(self):
        self.install(self.package("0.1.1"))
        # The release has no checksum: curl fails the fetch, so the archive is
        # never downloaded and the installed app stays.
        self.mock_download(self.package("0.1.0"), prefix="missing")
        self.install(None, success=False)
        self.assertEqual(subprocess.check_output([self.desktop_bin, "--version"], text=True).strip(), "agent-interface-desktop 0.1.1")
        self.assertEqual((self.root / "downloads").read_text().splitlines(), ["agent-interface-x86_64-unknown-linux-gnu.tar.gz.sha256"])

    def test_download_checksum_mismatch_preserves_installation(self):
        self.install(self.package("0.1.1"))
        archive = self.package("0.1.0")
        with archive.open("ab") as stream:
            stream.write(b"corrupt")
        self.mock_download(archive)
        self.command("sleep", 'case "$1" in 2|4|8|16) exit 0;; *) exec /bin/sleep "$@";; esac')
        self.install(None, success=False)
        self.assertEqual(subprocess.check_output([self.desktop_bin, "--version"], text=True).strip(), "agent-interface-desktop 0.1.1")

    def unreliable_download(self, archive, outcomes):
        self.env.update(TEST_ARCHIVE=str(archive), TEST_OUTCOMES=','.join(outcomes),
                        TEST_TRANSFERS=str(self.root / "transfers"))
        self.command("sleep", 'case "$1" in 2|4|8|16) exit 0;; *) exec /bin/sleep "$@";; esac')
        stub = self.root / "download.py"
        stub.write_text('''import json, os, sys
from pathlib import Path
args = sys.argv[1:]
output = Path(args[args.index('-o') + 1])
url = next(arg for arg in args if arg.startswith('https://'))
archive = Path(os.environ['TEST_ARCHIVE'])
if url.endswith('/releases/latest'):
    print('https://github.com/eandualem/agent-interface/releases/tag/vfixture', end='')
    sys.exit(0)
assert '/releases/download/vfixture/' in url
if url.endswith('.sha256'):
    output.write_bytes(Path(str(archive) + '.sha256').read_bytes())
    sys.exit(0)
assert '--continue-at' in args and args[args.index('--continue-at') + 1] == '-'
assert '--max-time' not in args
assert args[args.index('--speed-limit') + 1] == '1'
assert args[args.index('--speed-time') + 1] == '60'
log = Path(os.environ['TEST_TRANSFERS'])
records = json.loads(log.read_text()) if log.exists() else []
offset = output.stat().st_size if output.exists() else 0
records.append(offset)
log.write_text(json.dumps(records))
plan = os.environ['TEST_OUTCOMES'].split(',')
outcome = plan[min(len(records) - 1, len(plan) - 1)]
if outcome in ('33', '416', '503', '404'):
    print(outcome if outcome != '33' else '200', end='')
    sys.exit(33 if outcome == '33' else 0 if outcome == '416' else 22)
data = archive.read_bytes()
if outcome == 'corrupt':
    output.write_bytes(b'bad archive')
else:
    end = len(data) if outcome == 'ok' else min(len(data) - 1, offset + 17)
    with output.open('ab') as stream:
        stream.write(data[offset:end])
print('206' if offset else '200', end='')
sys.exit(0 if outcome in ('ok', 'corrupt') else int(outcome))
''')
        self.command("curl", f"exec {shlex.quote(sys.executable)} {shlex.quote(str(stub))} \"$@\"")

    def real_resume(self, tool='curl', reject_range=False):
        repository = 'https://github.com/eandualem/agent-interface'
        archive = self.package()
        body = archive.read_bytes()
        checksum = Path(str(archive) + '.sha256').read_bytes()
        offsets = []
        heads = []

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_HEAD(self):
                heads.append(self.path)
                if self.path == '/releases/latest':
                    self.send_response(302)
                    # GitHub names the whole address. curl follows it by itself, so it must be this server's.
                    self.send_header('Location', f'{"" if tool == "curl" else repository}/releases/tag/vfixture')
                elif self.path == '/releases/tag/vfixture':
                    self.send_response(200)
                else:
                    self.send_response(404)
                self.send_header('Content-Length', '0')
                self.end_headers()

            def do_GET(self):
                if not self.path.startswith('/releases/download/vfixture/'):
                    self.send_error(404)
                    return
                if self.path.endswith('.sha256'):
                    self.send_response(200)
                    self.send_header('Content-Length', str(len(checksum)))
                    self.end_headers()
                    self.wfile.write(checksum)
                    return
                offset = int(self.headers.get('Range', 'bytes=0-')[6:-1])
                offsets.append(offset)
                if reject_range and len(offsets) == 2:
                    self.send_response(416)
                    self.send_header('Content-Range', f'bytes */{len(body)}')
                    self.send_header('Content-Length', '0')
                    self.end_headers()
                    return
                self.send_response(206 if offset else 200)
                self.send_header('Content-Length', str(len(body) - offset))
                if offset:
                    self.send_header('Content-Range', f'bytes {offset}-{len(body) - 1}/{len(body)}')
                self.end_headers()
                if len(offsets) == 1:
                    self.wfile.write(body[:37])
                    self.wfile.flush()
                    self.connection.shutdown(socket.SHUT_RDWR)
                    self.connection.close()
                else:
                    self.wfile.write(body[offset:])

        server = http.server.HTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        real = shutil.which(tool)
        self.assertIsNotNone(real)
        proxy = self.root / 'proxy.py'
        # Only this fixture routes GitHub requests through its local HTTP
        # server. The real tool resolves HEAD redirects and transfers the archive;
        # translate its effective local URL back for production's origin check.
        local = f'http://127.0.0.1:{server.server_port}'
        direct = ['--noproxy', '*'] if tool == 'curl' else ['--no-proxy']
        proxy.write_text('import subprocess, sys\n' +
                         f'local, repository = {local!r}, {repository!r}\n' +
                         'args = [arg.replace("=https", "=http").replace(repository, local) for arg in sys.argv[1:]]\n' +
                         f'result = subprocess.run([{real!r}, *{direct!r}, *args], stdout=subprocess.PIPE)\n' +
                         'sys.stdout.buffer.write(result.stdout.replace(local.encode(), repository.encode()))\n' +
                         'sys.exit(result.returncode)\n')
        self.command(tool, f'exec {shlex.quote(sys.executable)} {shlex.quote(str(proxy))} "$@"')
        try:
            result = self.install(None)
            if reject_range:
                self.assertIn('Server could not resume', result.stderr)
            self.assertEqual(heads[:2], ['/releases/latest', '/releases/tag/vfixture'])
            self.assertEqual(offsets, [0, 37, 0] if reject_range else [0, 37])
            self.assertEqual((self.destination.parent / '.agent-interface-download/archive.part').read_bytes(), body)
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=5)

    def test_real_curl_resumes_a_truncated_http_response(self):
        self.real_resume()

    def test_real_curl_range_rejection_starts_fresh(self):
        self.real_resume(reject_range=True)

    def without(self, *names):
        """Everything on this computer's PATH but `names`, which a new one lacks."""
        rest = self.root / 'rest'
        rest.mkdir()
        for folder in os.environ['PATH'].split(os.pathsep):
            for found in Path(folder).iterdir() if Path(folder).is_dir() else ():
                if found.name not in names and not (rest / found.name).is_symlink():
                    (rest / found.name).symlink_to(found)
        self.env['PATH'] = f'{self.tools}{os.pathsep}{rest}'
        for name in names:
            self.assertIsNone(shutil.which(name, path=self.env['PATH']))

    # A new Ubuntu desktop has wget and no curl; a Mac has no wget.
    @unittest.skipUnless(shutil.which('wget'), 'no wget here')
    def test_without_curl_wget_resumes_a_truncated_response(self):
        self.without('curl')
        self.real_resume('wget')

    @unittest.skipUnless(shutil.which('wget'), 'no wget here')
    def test_without_curl_wget_starts_fresh_when_the_range_is_rejected(self):
        self.without('curl')
        self.real_resume('wget', reject_range=True)

    def wget_answers(self, latest, archive=None):
        """A wget that says as much as GitHub's answers make it say."""
        self.without('curl', 'wget')
        self.env.update(TEST_LATEST=latest, TEST_ARCHIVE=str(archive), TEST_ASKED=str(self.root / 'asked'))
        self.command('wget', '''
for last do :; done
printf '%s\\n' "$*" >> "$TEST_ASKED"
case "$*" in
    *--spider*/releases/latest)
        if [ -z "$TEST_LATEST" ]; then
            printf '%s\\n' "ERROR: cannot verify github.com's certificate:" '  Issued certificate not yet valid.' \
                "To connect to github.com insecurely, use \`--no-check-certificate'." >&2; exit 5
        fi
        printf '  HTTP/1.1 302 Found\\n  Location: %s\\r\\n' "$TEST_LATEST" >&2; exit 8;;
    *--spider*) echo '  HTTP/1.1 200 OK' >&2; exit 0;;
esac
output= log=
while [ "$#" -gt 0 ]; do
    if [ "$1" = --output-document ]; then output=$2; fi
    if [ "$1" = --output-file ]; then log=$2; fi
    shift
done
case "$last" in
    *.sha256) cp "$TEST_ARCHIVE.sha256" "$output";;
    *) : > "$output"; printf '  HTTP/1.1 404 Not Found\\n2026-01-01 00:00:00 ERROR 404: Not Found.\\n\\n' > "$log"; exit 8;;
esac''')

    def test_without_curl_only_https_is_followed(self):
        self.wget_answers('http://github.com/eandualem/agent-interface/releases/tag/vfixture')
        result = self.install(None, success=False)
        self.assertIn('Could not find the latest release', result.stderr)
        asked = (self.root / 'asked').read_text().splitlines()
        self.assertEqual(len(asked), 1, asked)
        self.assertIn('--max-redirect=0', asked[0])
        self.assertIn('--secure-protocol=TLSv1_2', asked[0])

    def test_without_curl_wget_says_why_it_failed(self):
        self.wget_answers('')
        result = self.install(None, success=False)
        self.assertIn('Issued certificate not yet valid.', result.stderr)
        self.assertNotIn('no-check-certificate', result.stderr)

    def test_without_curl_a_missing_archive_ends_the_install(self):
        self.wget_answers('https://github.com/eandualem/agent-interface/releases/tag/vfixture', self.package())
        result = self.install(None, success=False)
        self.assertIn('HTTP 404', result.stderr)
        self.assertIn('ERROR 404: Not Found.', result.stderr)
        self.assertNotIn('attempt 2/5', result.stderr)
        self.assertFalse(self.destination.exists())

    def test_without_curl_or_wget_the_installer_names_both(self):
        self.without('curl', 'wget')
        result = self.install(None, success=False)
        self.assertIn('Install curl or wget and retry.', result.stderr)

    def test_download_resumes_after_reset_and_stall(self):
        self.unreliable_download(self.package(), ['56', '28', 'ok'])
        result = self.install(None)
        self.assertEqual(json.loads((self.root / 'transfers').read_text()), [0, 17, 34])
        self.assertIn('attempt 3/5; 34 bytes saved', result.stderr)
        self.assertTrue(self.desktop_bin.exists())

    def test_download_exhaustion_retains_bytes_for_next_installer_run(self):
        self.wsl()
        self.unreliable_download(self.package(), ['56'] * 5 + ['ok'])
        result = self.install(None, success=False)
        self.assertIn('rerun the installer to resume', result.stderr)
        self.assertFalse((self.root / 'system-actions').exists())
        self.assertFalse(self.destination.exists())
        self.install(None)
        self.assertEqual(json.loads((self.root / 'transfers').read_text()), [0, 17, 34, 51, 68, 85])
        self.assertIn('-v', (self.root / 'system-actions').read_text())
        # A verified archive is also reused if a later installation step failed.
        self.install(None)
        self.assertEqual(len(json.loads((self.root / 'transfers').read_text())), 6)

    def test_changed_release_does_not_resume_old_bytes(self):
        self.unreliable_download(self.package('0.0.0'), ['56'] * 5 + ['ok'])
        self.install(None, success=False)
        self.package('0.0.1')
        self.install(None)
        self.assertEqual(json.loads((self.root / 'transfers').read_text())[-1], 0)
        self.assertEqual(subprocess.check_output([self.desktop_bin], text=True).strip(), 'agent-interface-desktop 0.0.1')

    def test_download_recovers_when_server_rejects_range(self):
        for rejection in ('33', '416'):
            with self.subTest(rejection=rejection):
                archive = self.package('0.0.' + rejection)
                (self.root / 'transfers').unlink(missing_ok=True)
                self.unreliable_download(archive, ['56', rejection, 'ok'])
                self.install(None)
                self.assertEqual(json.loads((self.root / 'transfers').read_text()), [0, 17, 0])

    def test_download_retries_server_error_and_corrupt_success(self):
        self.unreliable_download(self.package(), ['503', 'corrupt', 'ok'])
        self.install(None)
        self.assertEqual(json.loads((self.root / 'transfers').read_text()), [0, 0, 0])

    def test_download_missing_asset_does_not_loop_or_claim_network_failure(self):
        self.unreliable_download(self.package(), ['404'])
        result = self.install(None, success=False)
        self.assertIn('HTTP 404', result.stderr)
        self.assertEqual(json.loads((self.root / 'transfers').read_text()), [0])
        self.assertFalse(self.destination.exists())

    def test_release_resolution_requires_a_tag_in_the_same_repository(self):
        self.command('curl', "printf 'https://example.invalid/releases/tag/vfixture'")
        result = self.install(None, success=False)
        self.assertIn('did not resolve to a release tag', result.stderr)
        self.assertFalse((self.destination.parent / '.agent-interface-download').exists())

    def test_download_cache_rejects_symlink(self):
        archive = self.package()
        self.unreliable_download(archive, ['ok'])
        parent = self.destination.parent
        parent.mkdir(parents=True)
        cache = parent / '.agent-interface-download'
        cache.mkdir()
        outside = self.root / 'unrelated'
        outside.write_text('preserve')
        (cache / 'archive.part').symlink_to(outside)
        self.install(None, success=False)
        self.assertEqual(outside.read_text(), 'preserve')
        self.assertFalse((self.root / 'transfers').exists())

    def test_install_update_and_preserve_data(self):
        library = self.home / ".local/share/agent-interface/layouts.db"
        library.parent.mkdir(parents=True)
        library.write_bytes(b"preserve")
        self.install(self.package())
        self.assertEqual(subprocess.check_output([self.desktop_bin, "--version"], text=True).strip(), "agent-interface-desktop 0.0.0")
        self.assertIn(f"Icon={self.destination}/agent-interface.png\n", self.launcher.read_text())
        self.install(self.package("0.0.1"))
        self.assertEqual(subprocess.check_output([self.desktop_bin, "--version"], text=True).strip(), "agent-interface-desktop 0.0.1")
        self.assertEqual(library.read_bytes(), b"preserve")
        # Exec quoting must survive desktop string unescaping before argument parsing.
        entry = next(line[5:] for line in self.launcher.read_text().splitlines() if line.startswith("Exec="))
        entry = entry.replace("\\\\", "\\")
        path = shlex.split(entry)[0].replace("\\$", "$").replace("%%", "%")
        self.assertEqual(Path(path).resolve(), self.desktop_bin.resolve())

    def test_reject_corrupt_wrong_target_and_unsafe_archive(self):
        archive = self.package()
        with archive.open("ab") as stream:
            stream.write(b"corrupt")
        self.install(archive, success=False)
        self.assertFalse(self.destination.exists())
        self.install(self.package(target="aarch64-unknown-linux-gnu"), success=False)
        self.assertFalse(self.destination.exists())
        self.install(self.package(extra={"agent-interface/../../escape": "no"}), success=False)
        self.assertFalse((self.root / "escape").exists())
        self.assertFalse(self.destination.exists())

    def test_refuse_unmanaged_installation(self):
        self.destination.mkdir(parents=True)
        (self.destination / "mine").write_text("preserve")
        self.install(self.package(), success=False)
        self.assertEqual((self.destination / "mine").read_text(), "preserve")

    def test_folders_core_checks_are_made_under_the_umask_without_group_write(self):
        # Core's installer refuses a ~/Applications or ~/.local/bin
        # that other accounts can change; the app's installer makes them,
        # and a stricter umask still holds.
        for mac in (False, True):
            for umask, mode in (("002", 0o755), ("077", 0o700)):
                with self.subTest(mac=mac, umask=umask):
                    if mac:
                        self.command("uname", 'case "$1" in -s) echo Darwin;; -m) echo arm64;; esac')
                        self.command("codesign", "exit 0")
                    folder = self.home / ("Applications" if mac else ".local/bin")
                    shutil.rmtree(folder, ignore_errors=True)
                    archive = self.package(target="aarch64-apple-darwin" if mac else "x86_64-unknown-linux-gnu")
                    result = subprocess.run(["sh", "-c", f'umask {umask} && exec sh "$@"', "sh",
                                             str(self.installer), "--archive", str(archive)], env=self.env,
                                            capture_output=True, text=True, timeout=60, start_new_session=True)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertEqual(folder.stat().st_mode & 0o777, mode)

    def test_mac_update_and_rollback(self):
        self.command("uname", 'case "$1" in -s) echo Darwin;; -m) echo arm64;; esac')
        self.command("codesign", "exit 0")
        destination = self.home / "Applications/Agent Interface.app"
        binary = destination / "Contents/MacOS/agent-interface-desktop"
        self.install(self.package(target="aarch64-apple-darwin"))
        # A failed replacement restores the previous bundle.
        self.command("mv", 'case "$1" in */.agent-interface-stage.*/"Agent Interface.app") exit 1;; esac\n'
                     'exec /bin/mv "$@"')
        self.install(self.package("0.0.1", target="aarch64-apple-darwin"), success=False)
        self.assertEqual(subprocess.check_output([binary, "--version"], text=True).strip(), "agent-interface-desktop 0.0.0")
        (self.tools / "mv").unlink()
        self.install(self.package("0.0.1", target="aarch64-apple-darwin"))
        self.assertEqual(subprocess.check_output([binary, "--version"], text=True).strip(), "agent-interface-desktop 0.0.1")
        self.install(self.package("0.0.2", target="aarch64-apple-darwin"))
        self.assertEqual(subprocess.check_output([binary, "--version"], text=True).strip(), "agent-interface-desktop 0.0.2")

    def test_mac_download_installs_the_latest_release(self):
        self.command("uname", 'case "$1" in -s) echo Darwin;; -m) echo arm64;; esac')
        self.command("codesign", "exit 0")
        self.mock_download(self.package("0.1.1", target="aarch64-apple-darwin"))
        self.install(None)
        binary = self.home / "Applications/Agent Interface.app/Contents/MacOS/agent-interface-desktop"
        self.assertEqual(subprocess.check_output([binary, "--version"], text=True).strip(), "agent-interface-desktop 0.1.1")
        self.assertEqual((self.root / "downloads").read_text().splitlines(), [
            "agent-interface-aarch64-apple-darwin.tar.gz.sha256",
            "agent-interface-aarch64-apple-darwin.tar.gz"])

    @unittest.skipIf(any(os.path.exists(place + "/bin/tmux") for place in ("/opt/homebrew", "/usr/local")),
                     "a tmux where the installer looks too")
    def test_mac_app_with_its_own_tmux_needs_no_other(self):
        self.without("tmux")
        self.command("uname", 'case "$1" in -s) echo Darwin;; -m) echo arm64;; esac')
        self.command("codesign", "exit 0")
        asks = "Install tmux 3.4 or newer"
        # A release from before the app brought one still needs the person's.
        older = self.install(self.package(target="aarch64-apple-darwin"))
        self.assertIn(asks, older.stdout)
        own = {"Agent Interface.app/Contents/Helpers/tmux": "#!/bin/sh\necho 'tmux 3.8a'\n"}
        newer = self.install(self.package("0.0.1", target="aarch64-apple-darwin", extra=own))
        self.assertNotIn(asks, newer.stdout)

    def test_rollback_after_launcher_failure(self):
        self.install(self.package())
        before = self.launcher.read_bytes()
        # Model a cross-filesystem move that damages the destination before failing.
        self.command("mv", 'for last do :; done\ncase "$last" in *.desktop)\n'
                     'case "$*" in *launcher.*) echo partial > "$last"; exit 1;; esac;; esac\n'
                     'exec /bin/mv "$@"')
        self.install(self.package("0.0.1"), success=False)
        self.assertEqual(subprocess.check_output([self.desktop_bin, "--version"], text=True).strip(), "agent-interface-desktop 0.0.0")
        self.assertEqual(self.launcher.read_bytes(), before)

    def test_preserve_launcher_backup_when_restore_fails(self):
        self.install(self.package())
        before = self.launcher.read_bytes()
        self.command("mv", 'for last do :; done\ncase "$last" in *.desktop) '
                     'echo partial > "$last"; exit 1;; esac\nexec /bin/mv "$@"')
        self.install(self.package("0.0.1"), success=False)
        self.assertEqual(subprocess.check_output([self.desktop_bin, "--version"], text=True).strip(), "agent-interface-desktop 0.0.0")
        backups = list(self.launcher.parent.glob(".agent-interface-previous.*"))
        self.assertEqual(len(backups), 1)
        self.assertEqual(backups[0].read_bytes(), before)


    def core_releases(self):
        """Serve the app and fixture Core releases, signed with a test key."""
        self.releases = self.root / "releases"
        self.releases.mkdir()
        self.keys = self.root / "keys"
        self.keys.mkdir()
        fixture = core_fixture()
        subprocess.run([fixture, "keygen", str(self.keys)], check=True)
        self.env.update(TEST_CORE_FIXTURE=fixture, CORE_FIXTURE_KEY=(self.keys / "public").read_text(),
                        TEST_ARCHIVE=str(self.package()), TEST_RELEASES=str(self.releases),
                        TEST_DOWNLOADS=str(self.root / "downloads"), TEST_SLEEPS=str(self.root / "sleeps"))
        self.core_cli = self.home / ".local/bin/agent-interface"
        self.command("sleep", 'printf "%s\\n" "$1" >> "$TEST_SLEEPS"')
        stub = self.root / "download.py"
        # Files are served from releases/TAG/NAME. NAME.once, when present,
        # is served in its place once, and NAME.gone makes it missing once,
        # as while the latest release changes. TEST_INTERRUPT interrupts the
        # installer at its first Core download.
        stub.write_text('''import os, shutil, signal, sys
from pathlib import Path
args = sys.argv[1:]
url = next(arg for arg in args if arg.startswith('https://'))
if url.endswith('/releases/latest'):
    print('https://github.com/eandualem/agent-interface/releases/tag/vfixture', end='')
    sys.exit(0)
output = Path(args[args.index('-o') + 1])
tag, name = url.split('/releases/download/', 1)[1].split('/')
archive = os.environ['TEST_ARCHIVE']
if tag == 'vfixture':
    shutil.copyfile(archive + '.sha256' if name.endswith('.sha256') else archive, output)
else:
    with open(os.environ['TEST_DOWNLOADS'], 'a') as log:
        log.write(f'{tag}/{name}\\n')
    if os.environ.get('TEST_INTERRUPT'):
        os.kill(os.getppid(), signal.SIGINT)
        sys.exit(22)
    served = Path(os.environ['TEST_RELEASES'], tag, name)
    once = served.with_name(name + '.once')
    gone = served.with_name(name + '.gone')
    if gone.exists():
        gone.unlink()
        print('curl: (22) The requested URL returned error: 404', file=sys.stderr)
        sys.exit(22)
    elif once.exists():
        once.rename(output)
    elif served.exists():
        shutil.copyfile(served, output)
    else:
        print('curl: (22) The requested URL returned error: 404', file=sys.stderr)
        sys.exit(22)
if '--write-out' in args:
    print('200', end='')
''')
        self.command("curl", f"exec {shlex.quote(sys.executable)} {shlex.quote(str(stub))} \"$@\"")

    def sign(self, path):
        subprocess.run([core_fixture(), "sign", str(self.keys), str(path)], check=True)

    def publish_core(self, version, targets=("x86_64-unknown-linux-gnu",), digest=None):
        """Publish Core VERSION and point the latest release at it."""
        release = self.releases / f"core-v{version}"
        release.mkdir()
        lines = ["agent-interface-core-release-manifest 1", f"version {version}"]
        for target in targets:
            name = f"agent-interface-core-{version}-{target}.tar.gz"
            members = [
                ("agent-interface", f"#!/bin/sh\necho 'agent-interface {version}'\n", 0o755),
                ("LICENSE", "MIT\n", 0o644),
                ("THIRD-PARTY-NOTICES", "Notices\n", 0o644),
            ]
            if target.endswith("-apple-darwin"):
                members += [
                    ("Agent Interface Core.app/Contents/Info.plist", "<plist/>\n", 0o644),
                    ("Agent Interface Core.app/Contents/MacOS/AgentInterfaceCore", "#!/bin/sh\n", 0o755),
                    ("Agent Interface Core.app/Contents/_CodeSignature/CodeResources", "signed\n", 0o644),
                ]
            with tarfile.open(release / name, "w:gz") as tar:
                for member, text, mode in members:
                    info = tarfile.TarInfo(member)
                    data = text.encode()
                    info.size, info.mode = len(data), mode
                    tar.addfile(info, io.BytesIO(data))
            sha256 = digest or hashlib.sha256((release / name).read_bytes()).hexdigest()
            lines.append(f"artifact {target} {name} {sha256}")
        manifest = release / "agent-interface-core-release-manifest"
        manifest.write_text("\n".join(lines) + "\n")
        self.sign(manifest)
        latest = self.releases / "core-latest"
        latest.mkdir(exist_ok=True)
        for name in (manifest.name, manifest.name + ".minisig"):
            shutil.copyfile(release / name, latest / name)
        return latest / (manifest.name + ".minisig")

    def bad_signature(self):
        """A signature by the test key of other bytes than the manifest."""
        other = self.root / "other"
        other.write_text("another manifest\n")
        self.sign(other)
        return Path(str(other) + ".minisig").read_bytes()

    def core_version(self):
        return subprocess.check_output([self.core_cli], text=True).strip()

    def core_downloads(self):
        path = self.root / "downloads"
        return path.read_text().splitlines() if path.exists() else []

    def assert_app_installed(self, result):
        self.assertEqual(subprocess.check_output([self.desktop_bin, "--version"], text=True).strip(), "agent-interface-desktop 0.0.0")
        self.assertIn(f"Installed {self.destination}", result.stdout)

    LATEST = ["core-latest/agent-interface-core-release-manifest", "core-latest/agent-interface-core-release-manifest.minisig"]

    def test_core_clean_install(self):
        self.core_releases()
        self.publish_core("0.2.0")
        result = self.install(None)
        self.assert_app_installed(result)
        self.assertEqual(self.core_version(), "agent-interface 0.2.0")
        self.assertEqual(self.core_cli.stat().st_mode & 0o777, 0o755)
        self.assertIn(f"Installed Agent Interface Core 0.2.0 in {self.core_cli}", result.stdout)
        self.assertEqual(self.core_downloads(), self.LATEST + [
            "core-v0.2.0/agent-interface-core-0.2.0-x86_64-unknown-linux-gnu.tar.gz"])
        self.assertEqual(sorted(path.name for path in self.core_cli.parent.iterdir()),
                         [".agent-interface-core", "agent-interface"])
        share = self.home / ".local/share/agent-interface-core"
        self.assertEqual((share / "LICENSE").read_text(), "MIT\n")
        self.assertEqual((share / "THIRD-PARTY-NOTICES").read_text(), "Notices\n")

    def home_with_every_quote(self):
        self.home = self.root / 'it\'s a home, $user% "name"'
        self.home.mkdir()
        self.env["HOME"] = str(self.home)

    def test_core_off_the_path_is_named_with_its_whole_path(self):
        self.home_with_every_quote()
        self.core_releases()
        self.publish_core("0.2.0")
        said = "this works at once: "
        command = self.install(None).stdout.split(said, 1)[1].splitlines()[0]
        ran = subprocess.run(["sh", "-c", command], env=self.env, capture_output=True, text=True)
        self.assertEqual(ran.stdout, "agent-interface 0.2.0\n", ran.stderr)
        self.env["PATH"] = f"{self.core_cli.parent}{os.pathsep}{self.env['PATH']}"
        self.assertNotIn(said, self.install(None).stdout)

    def test_core_behind_another_of_its_name_is_named_with_its_whole_path(self):
        self.core_releases()
        self.publish_core("0.2.0")
        self.command("agent-interface", "echo another program")
        self.env["PATH"] += os.pathsep + str(self.core_cli.parent)
        said = self.install(None).stdout
        self.assertIn("this works at once: ", said)
        command = said.split("this works at once: ", 1)[1].splitlines()[0]
        ran = subprocess.run(["sh", "-c", command], env=self.env, capture_output=True, text=True)
        self.assertEqual(ran.stdout, "agent-interface 0.2.0\n", ran.stderr)

    def test_core_command_of_the_sandbox_note_works(self):
        self.home_with_every_quote()
        self.sandbox_fixture()
        self.core_releases()
        self.publish_core("0.2.0")
        for on_path in (False, True):
            with self.subTest(on_path=on_path):
                if on_path:
                    self.env["PATH"] = f"{self.core_cli.parent}{os.pathsep}{self.env['PATH']}"
                said = self.install(None).stderr
                command = said.split("and check with:\n", 1)[1].splitlines()[0].strip()
                self.assertEqual(command.startswith("agent-interface "), on_path)
                ran = subprocess.run(["sh", "-c", command], env=self.env, capture_output=True, text=True)
                self.assertEqual(ran.stdout, "agent-interface 0.2.0\n", ran.stderr)

    def test_core_bad_signature_is_downloaded_again_once(self):
        self.core_releases()
        signature = self.publish_core("0.2.0")
        signature.with_name(signature.name + ".once").write_bytes(self.bad_signature())
        result = self.install(None)
        self.assertEqual(self.core_version(), "agent-interface 0.2.0")
        self.assertIn("again in 5 seconds", result.stderr)
        self.assertEqual((self.root / "sleeps").read_text(), "5\n")
        self.assertEqual(self.core_downloads()[:4], self.LATEST * 2)

    def test_core_missing_file_is_downloaded_again_once(self):
        self.core_releases()
        signature = self.publish_core("0.2.0")
        signature.with_name(signature.name + ".gone").write_text("")
        result = self.install(None)
        self.assertEqual(self.core_version(), "agent-interface 0.2.0")
        self.assertIn("again in 5 seconds", result.stderr)
        self.assertEqual(self.core_downloads()[:4], self.LATEST * 2)

    def test_core_before_its_first_release_keeps_the_app(self):
        # The built-in release key is trusted, but no Core release has
        # been published yet.
        self.core_releases()
        del self.env["CORE_FIXTURE_KEY"]
        result = self.install(None)
        self.assert_app_installed(result)
        self.assertEqual((self.root / "sleeps").read_text(), "5\n")
        self.assertEqual(self.core_downloads(), self.LATEST * 2)
        self.assertIn("Agent Interface Core was not installed. Rerun the installer to try again.", result.stderr)
        self.assertFalse(self.core_cli.exists())

    def test_core_interrupt_keeps_the_app(self):
        self.core_releases()
        self.publish_core("0.2.0")
        self.env["TEST_INTERRUPT"] = "1"
        self.install(None, success=False)
        self.assertEqual(subprocess.check_output([self.desktop_bin, "--version"], text=True).strip(), "agent-interface-desktop 0.0.0")
        self.assertEqual(sorted(path.name for path in self.destination.parent.iterdir()),
                         [".agent-interface-download", "agent-interface"])
        self.assertFalse(self.core_cli.exists())

    def test_core_second_bad_signature_is_refused(self):
        self.core_releases()
        self.publish_core("0.2.0").write_bytes(self.bad_signature())
        result = self.install(None)
        self.assert_app_installed(result)
        self.assertFalse(self.core_cli.exists())
        self.assertIn("signature does not hold", result.stderr)
        self.assertIn("Agent Interface Core was not installed. Rerun the installer to try again.", result.stderr)
        self.assertEqual(self.core_downloads(), self.LATEST * 2)

    def test_core_older_release_is_refused(self):
        self.core_releases()
        self.publish_core("0.3.0")
        self.install(None)
        self.publish_core("0.2.0")
        result = self.install(None)
        self.assertIn("older than 0.3.0", result.stderr)
        self.assertIn("Agent Interface Core was not updated. Rerun the installer to try again.", result.stderr)
        self.assertEqual(self.core_version(), "agent-interface 0.3.0")

    def test_core_missing_target_and_wrong_digest_are_refused(self):
        self.core_releases()
        self.publish_core("0.2.0", targets=("aarch64-apple-darwin",))
        result = self.install(None)
        self.assertIn("has nothing for x86_64-unknown-linux-gnu", result.stderr)
        self.assertEqual(self.core_downloads(), self.LATEST)
        self.publish_core("0.3.0", digest="0" * 64)
        result = self.install(None)
        self.assertIn("digest differs", result.stderr)
        self.assertIn("Rerun the installer", result.stderr)
        self.assertFalse(self.core_cli.exists())
        self.assertEqual(sorted(path.name for path in self.core_cli.parent.iterdir()), [])

    def test_core_unmanaged_installation_is_left_in_place(self):
        self.core_releases()
        self.publish_core("0.2.0")
        self.core_cli.parent.mkdir(parents=True)
        self.core_cli.write_text("#!/bin/sh\necho unmanaged\n")
        self.core_cli.chmod(0o755)
        result = self.install(None)
        self.assert_app_installed(result)
        self.assertIn("existing Agent Interface Core installation was found and left in place", result.stderr)
        self.assertNotIn("Rerun the installer", result.stderr)
        self.assertEqual(self.core_downloads(), [])
        self.assertEqual(self.core_version(), "unmanaged")

    def test_linux_drops_only_owned_legacy_gui_link(self):
        old_link = self.home / ".local/bin/agent-interface"
        old_link.parent.mkdir(parents=True)
        old_link.symlink_to(self.destination / "bin/agent-interface")
        self.install(self.package())
        self.assertFalse(old_link.exists() or old_link.is_symlink())
        # A user-created symlink to the private desktop binary is unmanaged and preserved.
        old_link.symlink_to(self.desktop_bin)
        self.install(self.package("0.0.1"))
        self.assertTrue(old_link.is_symlink())
        self.assertEqual(os.readlink(old_link), str(self.desktop_bin))
        old_link.unlink()
        old_link.write_text("#!/bin/sh\necho 'agent-interface 0.5.0'\n")
        old_link.chmod(0o755)
        self.install(self.package("0.0.2"))
        self.assertEqual(old_link.read_text(), "#!/bin/sh\necho 'agent-interface 0.5.0'\n")


    def test_core_rerun_updates(self):
        self.core_releases()
        self.publish_core("0.2.0")
        self.install(None)
        self.publish_core("0.3.0")
        result = self.install(None)
        self.assertIn("Installed Agent Interface Core 0.3.0", result.stdout)
        self.assertEqual(self.core_version(), "agent-interface 0.3.0")

    def test_core_rerun_after_core_upgrade(self):
        self.core_releases()
        self.publish_core("0.2.0")
        self.install(None)
        # `agent-interface upgrade` replaces the program in place; it stays this
        # installer's, at the version it reports.
        self.core_cli.write_text("#!/bin/sh\necho 'agent-interface 0.4.0'\n")
        self.publish_core("0.3.0")
        result = self.install(None)
        self.assertIn("older than 0.4.0", result.stderr)
        self.assertEqual(self.core_version(), "agent-interface 0.4.0")
        self.publish_core("0.5.0")
        self.install(None)
        self.assertEqual(self.core_version(), "agent-interface 0.5.0")

    def test_core_mac_installs_the_bundle(self):
        self.command("uname", 'case "$1" in -s) echo Darwin;; -m) echo arm64;; esac')
        self.command("codesign", "exit 0")
        self.core_releases()
        self.env["TEST_ARCHIVE"] = str(self.package(target="aarch64-apple-darwin"))
        targets = ("aarch64-apple-darwin",)
        self.publish_core("0.2.0", targets=targets)
        bundle = self.home / "Applications/Agent Interface Core.app"
        result = self.install(None)
        self.assertIn(f"Installed Agent Interface Core 0.2.0 in {bundle}", result.stdout)
        self.assertEqual(os.readlink(self.core_cli), str(self.home / ".local/share/agent-interface-core/bin/agent-interface"))
        self.assertEqual(self.core_version(), "agent-interface 0.2.0")
        # With only the bundle left in place, a refused release leaves
        # Core not updated.
        self.core_cli.unlink()
        self.publish_core("0.3.0", targets=targets, digest="0" * 64)
        result = self.install(None)
        self.assertIn("digest differs", result.stderr)
        self.assertIn("Agent Interface Core was not updated. Rerun the installer to try again.", result.stderr)

    def test_core_build_without_a_key(self):
        self.core_releases()
        self.publish_core("0.2.0")
        self.env["CORE_FIXTURE_KEY"] = ""
        result = self.install(None)
        self.assert_app_installed(result)
        self.assertIn("Agent Interface Core is not published yet, so it was not installed.", result.stderr)
        self.assertNotIn("Rerun the installer", result.stderr)
        self.assertFalse(self.core_cli.exists())
        self.assertEqual(self.core_downloads(), [])

    def test_archive_installs_previous_v042_desktop_layout(self):
        archive = self.root / "legacy-v042.tar.gz"
        root = "agent-interface"
        executable = root + "/bin/agent-interface"
        files = {
            root + "/INSTALLER": APP_ID + "\n",
            root + "/TARGET": "x86_64-unknown-linux-gnu\n",
            root + "/agent-interface.png": "fixture icon",
            executable: "#!/bin/sh\n[ \"$1\" != core-install ] || exit 99\necho 'agent-interface 0.4.2'\n",
        }
        with tarfile.open(archive, "w:gz") as tar:
            for name, text in files.items():
                info = tarfile.TarInfo(name)
                data = text.encode()
                info.size = len(data)
                info.mode = 0o755 if name == executable else 0o644
                tar.addfile(info, io.BytesIO(data))
        archive.with_suffix(".gz.sha256").write_text(
            hashlib.sha256(archive.read_bytes()).hexdigest() + "  legacy-v042.tar.gz\n"
        )
        result = self.install(archive)
        legacy_bin = self.destination / "bin/agent-interface"
        self.assertTrue(legacy_bin.is_file())
        launcher_text = self.launcher.read_text()
        self.assertIn('/bin/agent-interface"\n', launcher_text)
        self.assertNotIn("agent-interface-desktop", launcher_text)
        self.assertNotIn("Installing Agent Interface Core", result.stdout)
        self.assertIn(
            "Installed a pre-0.5.0 Agent Interface release; skipping Agent Interface Core installation.",
            result.stdout,
        )


if __name__ == "__main__":
    unittest.main()
