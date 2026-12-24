"""Screens of terminal programs as they draw them, for whoever tells an empty input box from typed text by its colours.

Runs on a throwaway machine: the CLIs in a temporary directory, no account, a stand-in for the model on this machine, sample text only.
"""
import base64, json, os, shutil, subprocess, sys, tempfile, time, traceback
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
sys.path.insert(0, str(Path(__file__).parent))
from harness import DARK, LIGHT, Pane, asked
from standin import FAIL, OLD, serve

WORK = Path(tempfile.mkdtemp(prefix="otp-", dir="/tmp"))
os.environ["PROBE_TMP"] = str(WORK)
PATH = f"{WORK}/npm/node_modules/.bin:{WORK}/agy:" + os.environ["PATH"]
KEY = "nothing-for-the-stand-in-to-check"
CLEAN = {"PATH": PATH, "HOME": str(WORK / "install"), "LANG": "C.UTF-8"}
TMUX = os.environ.get("PROBE_TMUX") or f"{WORK}/tmux-3.6/tmux"

def do(command, most=240):
    done = subprocess.run(["bash", "-c", command], env=CLEAN, capture_output=True, text=True, timeout=most)
    return f"[{done.returncode}] {command[:90]}\n" + ("" if done.returncode == 0 else (done.stdout + done.stderr)[-900:])

def setup():
    (WORK / "install").mkdir()
    if os.environ.get("PROBE_TMUX"): return
    print(do("sudo -n apt-get update -q && sudo -n apt-get install -y -q libevent-dev libncurses-dev bison git"))
    jobs = [f"cd {WORK} && curl -fsSL https://github.com/tmux/tmux/releases/download/3.6/tmux-3.6.tar.gz | tar xz && cd tmux-3.6 && ./configure -q >/dev/null && make -s -j2 >/dev/null 2>&1 && ./tmux -V",
            f"npm install --silent --prefix {WORK}/npm @anthropic-ai/claude-code @openai/codex"]
    with ThreadPoolExecutor(3) as pool: print("\n".join(pool.map(do, jobs)))
    print(subprocess.run(["bash", "-c", "claude --version; codex --version"], env=CLEAN, capture_output=True, text=True).stdout)

def home(name):
    base = Path(tempfile.mkdtemp(prefix=f"{name}-", dir=WORK)); (base / "work").mkdir()
    subprocess.run(["git", "init", "-q", str(base / "work")], env=CLEAN)
    return base, base / "work", {"PATH": PATH, "HOME": str(base), "LANG": "C.UTF-8"}

def claude(port):
    base, cwd, env = home("claude"); (base / ".claude").mkdir()
    (base / ".claude.json").write_text(json.dumps({"hasCompletedOnboarding": True, "lastOnboardingVersion": "99.0.0", "customApiKeyResponses": {"approved": [KEY[-20:]], "rejected": []},
        "projects": {str(cwd): {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}}}))
    # It asks before it writes a file.
    (base / ".claude/settings.json").write_text(json.dumps({"permissions": {"defaultMode": "default"}, "theme": "auto"}))
    return "claude", env | {"ANTHROPIC_API_KEY": KEY, "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{port}", "ANTHROPIC_CUSTOM_HEADERS": f"x-probe-dir: {cwd}",
                            "DISABLE_AUTOUPDATER": "1", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"}, cwd

def codex(port):
    base, cwd, env = home("codex")
    (cwd / "sample.py").write_text(OLD); (base / ".codex").mkdir()
    # It may only read, so it asks before the edit.
    (base / ".codex/config.toml").write_text(f'''model = "probe"\nmodel_provider = "local"\napproval_policy = "on-request"\nsandbox_mode = "read-only"\ncheck_for_update_on_startup = false
[model_providers.local]\nname = "Local"\nbase_url = "http://127.0.0.1:{port}/v1"\nwire_api = "responses"\nenv_key = "LOCAL_KEY"
[projects."{cwd}"]\ntrust_level = "trusted"\n''')
    return "codex", env | {"LOCAL_KEY": "none"}, cwd

def agy(_):
    base, cwd, env = home("agy"); (base / ".gemini/antigravity-cli").mkdir(parents=True)
    (base / ".gemini/antigravity-cli/settings.json").write_text(json.dumps({"colorScheme": "adaptive"}))
    return "agy", env, cwd

def opencode(_):
    base, cwd, env = home("opencode")
    return "opencode", env | {"OPENCODE_DISABLE_AUTOUPDATE": "1"}, cwd

def pane(program, ground, port):
    command, env, cwd = {"claude": claude, "codex": codex, "agy": agy, "opencode": opencode}[program](port)
    pane = Pane(TMUX, command, env, cwd, (100, 40))
    # The pane's own style, set before the program starts and with no client at all, as Core will do it.
    fg, bg = LIGHT if ground == "light" else DARK
    pane.run("set-option", "-p", "-t", pane.pane, "window-style", f"fg=#{fg},bg=#{bg}")
    pane.start(); pane.settle(least=4, quiet=2.5, most=25)
    return pane

def screen(name, pane):
    """Plain first, to be read; then with its colours and every space, as base64."""
    return "\n".join([f"\n######## {name}", pane.screen().rstrip(), f"RECORDED {name}", base64.b64encode(pane.screen(True, whole=True).encode()).decode(), "END"])

def case(which):
    program, ground, what, port = which
    at, out, it = f"{program}-{ground}", [], None
    try:
        it = pane(program, ground, port)
        if "Make auto mode" in it.screen():
            # An offer it makes once, over its input box.
            if what == "typing": out.append(screen(f"{at}-offer", it))
            it.keys("Escape"); it.settle()
        if what == "typing":
            out.append(screen(f"{at}-empty", it))
            if program == "agy": return "\n".join(out)
            it.keys(text="Show me the cha"); it.settle(); out.append(screen(f"{at}-typed", it))
            if program == "opencode": return "\n".join(out)
            it.keys("C-u"); it.settle(); out.append(screen(f"{at}-cleared", it))
            it.keys(text=FAIL)
        else: it.keys(text="Show me the change")
        time.sleep(0.6); it.keys("Enter"); it.settle(least=4, quiet=2.5, most=25)
        out.append(screen(f"{at}-{'error' if what == 'typing' else 'question'}", it))
        if "Pane is dead" in it.screen(): out.append(f"######## {at} {what} FAILED, the program ended")
        return "\n".join(out + [f"asked: {asked(it.raw.read_bytes())}"])
    except Exception: return "\n".join(out + [f"######## {at} {what} FAILED", traceback.format_exc()])
    finally:
        if it: it.close()

def main():
    begin = time.time(); setup(); port = serve(); print(f"set up in {time.time() - begin:.0f} s", flush=True)
    cases = [(p, g, w, port) for g in ("light", "dark") for p, w in (("claude", "typing"), ("codex", "typing"), ("codex", "question"))]
    with ThreadPoolExecutor(4) as pool:
        for text in pool.map(case, cases): print(text, flush=True)
    print(f"all in {time.time() - begin:.0f} s"); shutil.rmtree(WORK, ignore_errors=True)

if __name__ == "__main__": main()
