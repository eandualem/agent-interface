"""What terminal programs ask for and send, by tmux version and by the colours they are told.

Runs on a throwaway machine: installs tmux 3.6 and 3.8a and the CLIs into a temporary directory, no account, no real session.
"""
import json, os, shutil, subprocess, sys, tempfile, time, traceback
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
sys.path.insert(0, str(Path(__file__).parent))
from harness import DARK, LIGHT, Pane, asked, kinds, styles
from standin import OLD, serve

HERE, WORK = Path(__file__).parent, Path(tempfile.mkdtemp(prefix="otp-", dir="/tmp"))
os.environ["PROBE_TMP"] = str(WORK)
PATH = f"{WORK}/npm/node_modules/.bin:{WORK}/agy:" + os.environ["PATH"]
KEY = "nothing-for-the-stand-in-to-check"
CLEAN = {"PATH": PATH, "HOME": str(WORK / "install"), "LANG": "C.UTF-8"}

def do(command, most=240):
    done = subprocess.run(["bash", "-c", command], env=CLEAN, capture_output=True, text=True, timeout=most)
    return f"[{done.returncode}] {command[:90]}\n" + ("" if done.returncode == 0 else (done.stdout + done.stderr)[-900:])

def tmux(version):
    return do(f"cd {WORK} && curl -fsSL https://github.com/tmux/tmux/releases/download/{version}/tmux-{version}.tar.gz | tar xz && cd tmux-{version} && ./configure -q >/dev/null && make -s -j2 >/dev/null 2>&1 && ./tmux -V")

def setup():
    (WORK / "install").mkdir()
    print(do("sudo -n apt-get update -q && sudo -n apt-get install -y -q tmux libevent-dev libncurses-dev bison git"))
    jobs = [lambda: tmux("3.6"), lambda: tmux("3.8a"), lambda: do(f"npm install --silent --prefix {WORK}/npm @anthropic-ai/claude-code @openai/codex"),
            lambda: do(f"curl -fsSL -o {WORK}/agy.sh https://antigravity.google/cli/install.sh && bash {WORK}/agy.sh --dir {WORK}/agy")]
    with ThreadPoolExecutor(4) as pool: print("\n".join(pool.map(lambda job: job(), jobs)))
    print(subprocess.run(["bash", "-c", "tmux -V; claude --version; codex --version; agy --version; git --version; rustc --version; gcc --version | head -1; ls --version | head -1"],
          env=CLEAN, capture_output=True, text=True).stdout)

def home(name):
    base = Path(tempfile.mkdtemp(prefix=f"{name}-", dir=WORK)); (base / "work").mkdir()
    subprocess.run(["git", "init", "-q", str(base / "work")], env=CLEAN)
    return base, base / "work"

def claude(theme, port):
    base, cwd = home("claude")
    (base / ".claude").mkdir()
    (base / ".claude.json").write_text(json.dumps({"hasCompletedOnboarding": True, "lastOnboardingVersion": "99.0.0", "customApiKeyResponses": {"approved": [KEY[-20:]], "rejected": []},
        "projects": {str(cwd): {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}}}))
    (base / ".claude/settings.json").write_text(json.dumps({"permissions": {"defaultMode": "acceptEdits"}} | ({"theme": theme} if theme else {})))
    env = {"PATH": PATH, "HOME": str(base), "LANG": "C.UTF-8", "ANTHROPIC_API_KEY": KEY, "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{port}", "ANTHROPIC_CUSTOM_HEADERS": f"x-probe-dir: {cwd}",
           "DISABLE_AUTOUPDATER": "1", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"}
    return "claude", env, cwd

def codex(_, port):
    base, cwd = home("codex")
    (cwd / "sample.py").write_text(OLD); (base / ".codex").mkdir()
    (base / ".codex/config.toml").write_text(f'''model = "probe"\nmodel_provider = "local"\napproval_policy = "never"\nsandbox_mode = "danger-full-access"\ncheck_for_update_on_startup = false
[model_providers.local]\nname = "Local"\nbase_url = "http://127.0.0.1:{port}/v1"\nwire_api = "responses"\nenv_key = "LOCAL_KEY"
[projects."{cwd}"]\ntrust_level = "trusted"\n''')
    return "codex", {"PATH": PATH, "HOME": str(base), "LANG": "C.UTF-8", "LOCAL_KEY": "none"}, cwd

def agy(scheme, _):
    base, cwd = home("agy"); (base / ".gemini/antigravity-cli").mkdir(parents=True)
    (base / ".gemini/antigravity-cli/settings.json").write_text(json.dumps({"colorScheme": scheme}))
    return "agy", {"PATH": PATH, "HOME": str(base), "LANG": "C.UTF-8"}, cwd

SHELL = r'''cp /etc/skel/.bashrc $HOME/; git config --global user.name Example; git config --global user.email git@example.com; git config --global init.defaultBranch main
printf 'one\ntwo\nthree\n' >a.txt; printf 'x\n' >b.txt; git add .; git commit -qm 'First'; printf 'one\n2  \nthree\nfour\n' >a.txt; printf 'y\n' >>b.txt; git add b.txt; touch new.txt
mkdir dir sticky; chmod 1777 sticky; ln -s dir link; ln -s nowhere broken; mkfifo pipe; touch run.sh archive.tar.gz picture.png sound.mp3 old.bak~; chmod +x run.sh
echo '== git status'; git -c color.ui=always status; echo '== git diff'; git -c color.ui=always diff; echo '== git log'; git -c color.ui=always log --graph --decorate --oneline
echo '== ls'; eval "$(dircolors -b)"; ls --color=always -d *; echo '== grep'; grep -n --color=always o a.txt
printf 'fn main() {\n    let unused = 1;\n    let x: u32 = "text";\n}\n' >m.rs; echo '== rustc'; rustc --color=always m.rs; printf 'int main() { int x = "text"; return y; }\n' >m.c; echo '== gcc'; gcc -fdiagnostics-color=always m.c
echo '== prompt'; exec bash'''

def case(which):
    program, setting, version, answer, colorterm, port = which
    binary = {"3.4": "/usr/bin/tmux"}.get(version, f"{WORK}/tmux-{version}/tmux")
    if program == "ask": command, env, cwd = f"python3 {HERE}/ask.py 1.5", {"PATH": PATH, "HOME": str(WORK / "install")}, WORK
    elif program == "shell":
        base, cwd = home("shell"); (base / "s.sh").write_text(SHELL)
        command, env = f"bash {base}/s.sh", {"PATH": PATH, "HOME": str(base), "LANG": "C.UTF-8", "RUSTUP_HOME": os.environ.get("RUSTUP_HOME", os.path.expanduser("~/.rustup"))}
    else: command, env, cwd = {"claude": claude, "codex": codex, "agy": agy}[program](setting, port)
    if colorterm: env = env | {"COLORTERM": "truecolor"}
    pane = Pane(binary, command, env, cwd, (120, 130 if program == "shell" else 90))
    out = [f"\n######## {program} setting={setting} tmux={version} told={answer} COLORTERM={'truecolor' if colorterm else 'unset'}"]
    try:
        if answer in ("light", "dark", "change", "silent"): pane.attach({"light": LIGHT, "silent": None}.get(answer, DARK))
        # The pane's own style, set before the program starts and with no client at all.
        if answer.startswith("style"): style(pane, DARK if answer == "style-change" else LIGHT)
        pane.start()
        if program == "ask":
            pane.settle(until="LISTENING", most=10)
            if answer == "change": pane.tell(LIGHT)
            if answer == "style-change": style(pane, LIGHT)
            pane.settle(until="DONE", most=10); return "\n".join(out + [pane.screen().strip(), f"errors: {pane.errors()}"])
        if program == "shell": pane.settle(until=r"\$ $|\$\s*\Z", most=25, least=4); return "\n".join(out + ["LINES", lines(program, pane)])
        pane.settle(least=3, quiet=2)
        if answer.startswith("late"): pane.attach(LIGHT if answer == "late" else None); pane.settle()
        if program in ("claude", "codex"): pane.keys(text="Show me the change"); time.sleep(0.6); pane.keys("Enter")
        open_edit, title = [], f"{program}/{setting}/{answer}{'/truecolor' if colorterm else ''}"
        if program in ("claude", "codex"): pane.settle(least=4, quiet=2.5, most=25)
        before = styles(pane.screen(True)); out += [f"asked: {asked(pane.raw.read_bytes())} errors: {pane.errors()}", f"kinds: {kinds(pane.screen(True))}", "SCREEN", pane.screen().rstrip()]
        main_lines = lines(title, pane)
        if program == "codex":
            # Its whole transcript, with the edit that the main screen folds away, in the same colours.
            pane.keys("C-t"); pane.settle(); out += ["TRANSCRIPT", pane.screen().rstrip()]
            open_edit = [lines(title + "/transcript", pane)]; pane.keys("C-t"); pane.settle()
        out += ["LINES", main_lines, *open_edit]
        if answer.endswith("change"):
            size = pane.raw.stat().st_size; pane.tell(LIGHT) if answer == "change" else style(pane, LIGHT); pane.settle(least=2.5); new = pane.raw.read_bytes()[size:]
            after = styles(pane.screen(True))
            out += [f"AFTER THE CHANGE: {len(new)} bytes, asked {asked(new)}; colours now {'the same' if set(before) == set(after) else 'others: ' + repr(sorted(set(after) - set(before))[:12])}"]
            pane.keys(text="x"); pane.settle(); after = styles(pane.screen(True))
            out += [f"after a key too: colours {'the same' if not set(after) - set(before) else 'others: ' + repr(sorted(set(after) - set(before))[:12])}"]
        return "\n".join(out)
    except Exception: return "\n".join(out + [traceback.format_exc()])
    finally: pane.close()

def style(pane, colours): pane.run("set-option", "-p", "-t", pane.pane, "window-style", f"fg=#{colours[0]},bg=#{colours[1]}")

def lines(name, pane):
    return "\n".join(f"{name}\t{sample}\t{fg}\t{bg}\t{attrs}\t{count}" for (fg, bg, attrs), (count, sample) in styles(pane.screen(True)).items())

def main():
    begin = time.time(); setup(); port = serve(); print(f"set up in {time.time() - begin:.0f} s", flush=True)
    # What the first run left open: Codex with its edit in sight, the pane's own style, a late client on 3.8a.
    cases = [("ask", "-", v, a) for v in ("3.4", "3.8a") for a in ("style", "style-change")]
    cases += [("codex", "-", "3.6", a) for a in ("none", "silent", "light", "dark", "late")]
    cases += [(p, s, v, "style") for p, s in (("codex", "-"), ("claude", "auto"), ("agy", "adaptive")) for v in ("3.4", "3.6", "3.8a")]
    cases += [("claude", "auto", v, "style-change") for v in ("3.4", "3.6", "3.8a")] + [("codex", "-", "3.6", "style-change")]
    cases += [("claude", "auto", "3.8a", "late"), ("agy", "adaptive", "3.8a", "late"), ("agy", "adaptive", "3.6", "dark")]
    cases = [(*c, False) for c in cases] + [("codex", "-", "3.6", "light", True)]
    with ThreadPoolExecutor(6) as pool:
        for text in pool.map(lambda c: case((*c, port)), cases): print(text, flush=True)
    print(f"all in {time.time() - begin:.0f} s"); shutil.rmtree(WORK, ignore_errors=True)

if __name__ == "__main__": main()
