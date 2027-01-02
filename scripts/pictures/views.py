#!/usr/bin/env python3
"""Shoot the Fleet and Setup quick views under Xvfb against a fake provider.

Usage: xvfb-run -a -s "-screen 0 1710x1076x24" dbus-run-session \
         python3 views.py ROOT OUT VIEW [THEME] [WIDTH HEIGHT]
VIEW: activity, interactions, access, skills, policies, plans, usage, team,
reviews, connections, github, or all (each in turn in one app session). Shots go to
OUT/<view>/NN-name.png; every request the app made goes to OUT/requests.json.
Each view is shot in error, empty and full states, opened, and at 900x800.
HOME, XDG and tmux are private to this run. The provider is fake and refuses
every write, so nothing changes state.
"""
import hashlib, json, re, sys, tempfile, time
from datetime import datetime, timedelta, timezone
from pathlib import Path
from urllib.parse import parse_qs, unquote

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
VIEWS = ["activity", "interactions", "access", "skills", "policies", "plans", "usage", "team", "reviews", "connections", "github"]
if len(sys.argv) < 4 or sys.argv[3] not in VIEWS + ["all"]:
    sys.exit(__doc__)
ROOT, OUT, VIEW = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
CHOSEN = VIEWS if VIEW == "all" else [VIEW]
OUT.mkdir(parents=True, exist_ok=True)
for old in [p for v in CHOSEN for p in (OUT / v).glob("*.png")]:
    old.unlink()
import http.server
from linux_smoke import DEFAULT_MACHINE, prepare_profile_env, send_json, start_unix_server, write_library
from window import open_window, window_manager

NOW = datetime.now(timezone.utc)
LOCAL, FAR, MNAME = DEFAULT_MACHINE, "e" * 64, "linux-build-1"
MODE = dict(view=None, fail=False, empty=False, fresh=False, waiting=False, missing=False)  # what the provider answers; toggled between shots
BROKEN = []  # fixture errors outside a failure mode asked for; any fails the run


def ago(minutes):
    return (NOW - timedelta(minutes=minutes)).strftime("%Y-%m-%dT%H:%M:%SZ")


def at(hours):
    return (NOW + timedelta(hours=hours)).strftime("%Y-%m-%dT%H:%M:%SZ")


def hexid(*parts, n=32):
    return hashlib.sha256("/".join(map(str, parts)).encode()).hexdigest()[:n]


def when(text):
    """An aware time from an RFC 3339 string (nanoseconds cut to micro), or None."""
    try:
        stamp = datetime.fromisoformat(re.sub(r"(\.\d{6})\d+", r"\1", text.replace("Z", "+00:00")))
    except (AttributeError, TypeError, ValueError):
        return None
    return stamp if stamp.tzinfo else stamp.replace(tzinfo=timezone.utc)


# ---- agents (one list for every view: Activity, Team, Access, Skills and Policies all read /api/agents) ----
CORE, SITE, IFACE, TRIAGE = "agent-interface-core", "product-website", "agent-interface", "issue-triage"
ROSTER = [  # name, runtime, model, role, superior, tags, repo
    ("atlas", "antigravity", "gemini-4-neon", "orchestrator", None, ["writer"], ""),
    ("Beacon", "antigravity", "gemini-4-neon", "coordinator", "atlas", ["research"], ""),
    ("harbor", "claude", "claude-fable-5-2", "coordinator", "atlas", [], ""),
    (CORE, "claude", "claude-fable-5-2", "main", "harbor", ["coder", "rust"], "agent-interface/agent-interface-core"),
    (IFACE, "claude", "claude-fable-5-2", "main", "harbor", ["coder", "rust"], "agent-interface/agent-interface"),
    (SITE, "claude", "claude-fable-5-2", "main", "harbor", ["coder", "web"], "example/website"),
    (TRIAGE, "codex", "gpt-6.3-astra", "main", "harbor", ["triage"], "agent-interface/agent-interface")]
CREW = {"accounts-055": [("coordinator", "claude", "claude-fable-5-2"), ("coder", "claude", "claude-opus-5-5"),
                         ("reviewer-1", "antigravity", "gemini-4-neon"), ("reviewer-2", "codex", "gpt-6.3-astra")],
        "delivery-055": [("coder", "claude", "claude-opus-5-5"), ("reviewer-astra", "codex", "gpt-6.3-astra"), ("reviewer-neon", "antigravity", "gemini-4-neon")]}
ROSTER += [(f"{s}-{r}", rt, mo, "swarm_coordinator" if r == "coordinator" else "swarm_member", CORE, [f"swarm:{s}"], ROSTER[3][6])
           for s, crew in CREW.items() for r, rt, mo in crew]
DONE = {"usage-machines": [("coder", "claude", "claude-opus-5-5"), ("reviewer", "codex", "gpt-6.3-astra")],  # finished swarms' crews:
        "p0-promotion-review": [("reviewer", "codex", "gpt-6.3-astra")]}  # retired, so not on the roster
# State changes per agent, minutes ago; the last one is its state now (Activity rows and Interactions spans).
SEEN = {SITE: [(1000, "busy"), (900, "idle"), (420, "busy"), (300, "idle"), (190, "busy"), (130, "waiting_for_human")],
        CORE: [(1380, "busy"), (1150, "idle"), (820, "busy"), (560, "waiting_for_human"), (520, "busy"), (330, "idle"), (300, "busy"), (95, "idle"), (72, "busy")],
        IFACE: [(1200, "busy"), (1000, "idle"), (400, "busy"), (210, "waiting_for_human"), (190, "busy"), (110, "idle")],
        TRIAGE: [(800, "busy"), (700, "idle"), (300, "busy"), (281, "idle"), (170, "busy"), (150, "idle"), (40, "busy"), (22, "idle")],
        "atlas": [(900, "busy"), (850, "idle"), (330, "busy"), (300, "idle"), (120, "busy"), (100, "waiting_for_human"), (80, "busy"), (32, "idle")],
        "Beacon": [(600, "busy"), (540, "idle"), (250, "busy"), (200, "idle")], "harbor": [(460, "busy"), (300, "waiting_for_human"), (280, "idle")],
        "accounts-055-coordinator": [(160, "busy"), (120, "idle"), (90, "busy")], "accounts-055-coder": [(158, "busy"), (60, "idle"), (40, "busy")],
        "accounts-055-reviewer-1": [(118, "busy"), (80, "idle")], "accounts-055-reviewer-2": [(118, "busy"), (70, "idle")],
        "delivery-055-coder": [(38, "busy"), (20, "idle")], "delivery-055-reviewer-astra": [(30, "busy"), (12, "idle")], "delivery-055-reviewer-neon": [(16, "busy")]}
CHANGES = sorted(((m, a, s) for a, seen in SEEN.items() for m, s in seen), key=lambda c: c[0])  # newest first
STATES = [dict(id=len(CHANGES) - i, agent=a, state=s, reason=None, at=ago(m)) for i, (m, a, s) in enumerate(CHANGES)]
ID = {r[0]: hexid("agent", r[0]) for r in ROSTER}
PURPOSE = {CORE: "Owns the service every agent runs on, and its releases.",
           "accounts-055-coder": "Writes the change its swarm was started for, and the tests that prove it."}
CAPS = ["folders", "repos", "agents", "revoke", "profile_settings", "named_browsers", "docker", "unsandbox_subordinates", "unsandboxed_prompts", "machines"]


def grant(name, i, g, status="active_in_launch"):
    return dict(id=hexid("grant", name, i), grant=g, status=status, agent_machine=LOCAL, agent_machine_name=MNAME,
                granted_at=ago(3000 + i), granted_by=None, status_detail=None)


GRANTS = {"atlas": [dict(kind="folder", entry="folder", machine=LOCAL, machine_name=MNAME, path="/home/me/Downloads", access="read", external_read_only=False)],
          CORE: [dict(kind="folder", entry="folder", machine=LOCAL, machine_name=MNAME, path="/home/me/ws/release-notes", access="write", external_read_only=False),
                 dict(kind="repository", repo="example/website", access="read_issues"), dict(kind="docker", machine=LOCAL, machine_name=MNAME)],
          SITE: [dict(kind="command_set", machine=LOCAL, machine_name=MNAME, working_directory="/home/me/ws/product-website",
                      entries=[dict(executable_realpath="/usr/bin/npm", label="npm", subcommand=["run", "deploy"])])]}
SSH = {CORE: [dict(kind="ssh_destination", machine=LOCAL, machine_name=MNAME, host="linux-build-2", port=22, user="me",
                   host_keys=[dict(type="ssh-ed25519", fingerprint="SHA256:EXAMPLEHOSTKEY1")],
                   identity=dict(type="ssh-ed25519", fingerprint="SHA256:EXAMPLEKEY1", label="work-laptop"))]}
EXTRAS = {k: dict(enabled=e, live=e, control=c, note=None) for k, e, c in
          (("hosted_connectors", False, "enforced"), ("synced_skills", True, "partial"), ("builtin_skills", True, "unsupported"), ("plugin_tools", False, "unverified"))}
DEV = dict(enabled=True, live=True, available=True, note=None, read_only=["/usr/local/bin", "/home/me/.cargo/bin", "/home/me/.rustup/toolchains"], writable=[])
# An agent that runs unsandboxed can't have it, though its swarms can.
NO_DEV = dict(enabled=False, live=None, available=False, read_only=[], writable=[],
              note="Development Access applies only to sandboxed launches; unsandboxed agents already run natively on the host.")
# What an agent's swarms begin with: one agent's is set, with a grant of a kind the app does not know.
SWARM_ACCESS = {CORE: dict(development_access=True, grants=[
    dict(kind="folder", entry="folder", machine=LOCAL, machine_name=MNAME, path="/home/me/ws/handbook", access="read", external_read_only=False),
    dict(kind="folder", entry="folder", machine=LOCAL, machine_name=MNAME, path="/srv/reference", access="read", external_read_only=True),
    dict(kind="repository", repo="example/handbook", access="read_issues"), dict(kind="calendar", calendar="team")])}
OUTSIDE = "path '%s' is outside the profile's Dedicated Workspace Root '/home/me/work'; set external_read_only=true for an owner read-only grant"


def below(name):
    return [each for r in ROSTER if r[4] == name for each in (r[0], *below(r[0]))]


def access(name, role, superior, repo, detail=False):
    top, coord = role == "orchestrator", role == "coordinator"
    mode = "unsandboxed" if top else "sandboxed"
    reach = dict(kind="profile", items=[]) if top else dict(kind="repositories", items=(
        [dict(repo="agent-interface/agent-interface-core", access="write", source="role")] if coord else
        [dict(repo=repo, access="write", source="own_repository")] if repo else []))
    placed = below(name)  # in the team by their place; one more is added by hand
    scope = dict(kind="team", agents=placed + (["Beacon"] if name == "harbor" else []), placed=placed) if coord else dict(kind="profile" if top else "none", agents=[])
    rec = dict(mode=mode, live_mode=mode, mode_pending_until_restart=False, unsandboxed_skip_prompts=top,
               execution_access=dict(grants=[grant(name, i, g) for i, g in enumerate(GRANTS.get(name, []) + (SSH.get(name, []) if detail else []))], reach=reach),
               target_scope=scope,
               capabilities={k: (top and k not in ("machines", "docker")) or (coord and k in ("folders", "repos", "agents")) for k in CAPS})
    if detail:
        rec.update(schema_version=2, revision=7, name=name, warning=None, restart_context=None, extras=EXTRAS, development_access=NO_DEV if top else DEV,
                   swarm_access=SWARM_ACCESS.get(name, dict(development_access=False, grants=[])),
                   consequences={k: f"Can change {k.replace('_', ' ')} for the agents in its target scope." for k in CAPS})
    else:
        rec.update(access_schema_version=2, access_revision=7)
    return rec


def agents():
    out = []
    for name, rt, model, role, sup, tags, repo in ROSTER:
        far = name == TRIAGE
        out.append(dict(name=name, registration_id=ID[name], configured=True, runtime=rt, model=model, role=role, superior=sup, tags=tags, repo=repo,
                        dir=f"/home/me/ws/{name}", state=SEEN[name][-1][1], reason=None, state_since=(NOW - timedelta(minutes=SEEN[name][-1][0])).timestamp(),
                        machine=dict(id=FAR if far else LOCAL, name="mac-mini" if far else MNAME), github=dict(mode="bot", source="default"),
                        **access(name, role, sup, repo)))
    return out


def swarm(who, name, a, z):
    crew = [dict(name=f"{name}-{r}", role=r if r == "coordinator" else r.split("-")[0], runtime=rt, model=mo) for r, rt, mo in CREW.get(name, [])]
    return dict(name=name, initiator=who, coordinator=crew[0]["name"] if crew else None, status="done" if z else "active", created_at=ago(a),
                completed_at=ago(z) if z else None, repo=f"agent-interface/{who}", issue_number=1716, members=crew)


SWARMS = [swarm(CORE, "accounts-055", 160, 0), swarm(CORE, "delivery-055", 38, 0), swarm(CORE, "p0-promotion-review", 535, 410),
          swarm(CORE, "toolchain-proof", 3480, 3210), swarm(CORE, "accounts-four-cli", 7900, 7500), swarm(IFACE, "usage-machines", 388, 295),
          swarm(IFACE, "quick-views", 1740, 1530)]

# ---- reviews (strict shape: the Reviews view drops the whole page on one bad item) ----
FINDINGS = [dict(severity="high", title="The refresh lock is released before the new token is written", file="crates/accounts/src/refresh.rs", line=212,
                 body="A second process that refreshes between the unlock and the write reads the old token and signs every other holder out."),
            dict(severity="low", title="No test signs a second holder out on purpose", file=None, line=None,
                 body="Add a test that refreshes from two processes and checks that the first keeps working.")]


def review(n, who, rt, a, z, state, verdict=None):
    found = FINDINGS if verdict == "request_changes" else FINDINGS[1:] if verdict == "approve" and n % 2 else []
    return dict(review_id=hexid("review", n), requester=dict(name=who, agent_id=ID[who]), repository=f"agent-interface/{who}",
                base=hexid("base", n, n=40), head=hexid("head", n, n=40), base_ref="develop", head_ref=f"swarm/accounts-055-{n}", runtime=rt,
                model=dict(codex="gpt-6.3-astra", antigravity="gemini-4-neon")[rt], effort="high", policy=dict(version_id="4"), verification="development",
                state=state, failure="The reviewer's session ended before it wrote a verdict." if state == "failed" else None, verdict=verdict,
                finding_count=len(found), requested_at=ago(a + 1), started_at=ago(a), finished_at=None if state == "running" else ago(z),
                usage=dict(input_tokens=12400, cache_read_tokens=48000, cache_write_tokens=6200, output_tokens=3400, reasoning_tokens=1900, total_tokens=70000),
                instructions="Focus on the refresh-token lock and on what a second holder sees.",
                summary="One blocking issue in the refresh lock and one missing test." if found else None, findings=found, captured=False)


CAPTURED = dict(review(10, IFACE, "codex", 18, 9, "completed"), captured=True,
                parse_error="The answer has no verdict.",
                summary="**Check the lock**\nA second process can still read the old token before `refresh` finishes.")
REVIEWS = sorted([CAPTURED, review(1, CORE, "codex", 402, 391, "completed", "request_changes"), review(2, CORE, "antigravity", 330, 322, "failed"),
                  review(3, CORE, "codex", 205, 193, "completed", "approve"), review(4, CORE, "codex", 52, 41, "completed", "request_changes"),
                  review(5, CORE, "codex", 1740, 1720, "completed", "approve"), review(6, IFACE, "codex", 128, 119, "completed", "request_changes"),
                  review(7, IFACE, "codex", 60, 47, "failed"), review(8, IFACE, "codex", 4, 0, "running"),
                  review(9, SITE, "codex", 78, 66, "completed", "approve")], key=lambda r: r["started_at"], reverse=True)
DETAIL_ONLY = ("instructions", "summary", "findings", "parse_error")


def run(n, who, prog, argv, a, z, code=0):
    return dict(id=f"run-{n}", agent=who, machine=LOCAL, machine_name=MNAME, request_id=None, grant_id=None, executable_realpath=f"/usr/bin/{prog}",
                argv=argv, working_directory=f"/home/me/ws/{who}", state="exited" if z else "running", exit_code=code if z else None,
                started_at=ago(a), ended_at=ago(z) if z else None, detail=None)


SWEEP, SUITE = ["scripts/sweep_target.py"], ["nextest", "run", "--workspace"]
RUNS = sorted([run(1, CORE, "python3", SWEEP, 600, 581), run(2, CORE, "cargo", ["build", "--release"], 372, 350), run(3, CORE, "python3", SWEEP, 176, 162),
               run(4, CORE, "cargo", SUITE, 70, 57, 1), run(5, CORE, "gh", ["pr", "checks", "1716"], 12, 0), run(6, SITE, "npm", ["run", "deploy"], 320, 312),
               run(7, SITE, "npm", ["run", "deploy"], 92, 86, 1), run(8, IFACE, "python3", SWEEP, 300, 292), run(9, IFACE, "python3", SWEEP, 64, 57),
               run(10, TRIAGE, "cargo", SUITE, 262, 243, 1), run(11, TRIAGE, "cargo", SUITE, 44, 22)], key=lambda r: r["started_at"], reverse=True)
BROWSERS = [dict(id="signed-in", name="Signed-in browser", machine=LOCAL, machine_name=MNAME, opens_at="https://google.com/", is_default=True, sites_revision=4,
                 signed_in_to=["google.com", "youtube.com", "claude.ai", "dash.example.com"], state="given", agents=3, holder=None),
            dict(id="github", name="GitHub", machine=LOCAL, machine_name=MNAME, opens_at="https://github.com/", is_default=False, sites_revision=None,
                 signed_in_to=["github.com"], state="in_use", agents=1, holder=dict(agent=None, since=ago(14), tabs=4))]
SITES = [dict(host="dash.example.com", agents=["atlas", "harbor", SITE], allow_all_agents=False), dict(host="mail.example.com", agents=["atlas"], allow_all_agents=False),
         dict(host="claude.ai", agents=[], allow_all_agents=True)]
BSESS = {"signed-in": [(CORE, 262, 228), ("atlas", 47, 30), (SITE, 250, 190)], "github": [(CORE, 1510, 1440)]}

# ---- interactions ----
LOG = [  # board 03: minutes ago, from, to, text, extras (fresh, kind, wait, bad, re, id, doc, link)
    [0, TRIAGE, CORE, 'The full Linux suite passes on `193d7c166`: 2,214 tests, none skipped.', dict(fresh=1)],
    [0, 'accounts-055-coordinator', 'accounts-055-reviewer-1', 'The fix is in `7be10c4`. Please read only the token store and its new test.', dict(fresh=1)],
    [1, 'accounts-055-coordinator', CORE, 'Round 2 found one blocking issue and the coder is fixing it now.\n- `renew()` drops the previous refresh token before the new one is stored.\n- A crash between the two signs the account out.\nThe rest of the change is approved by both reviewers. I expect a clean round in about 20 minutes.'],
    [2, 'accounts-055-coder', 'accounts-055-coordinator', 'Found it. I will write the new token first, then swap the two in one step, and add a test that stops the process between them.'],
    [4, IFACE, CORE, 'The second review round is running, and the full Mac sweep runs beside it.\nWhen both report I will fix what they find, or merge to local main, build and install the app. Nothing is pushed.'],
    [4, 'delivery-055-coder', CORE, 'Deliveries to one agent now leave in the order they were accepted, also after a restart. Both reviewers have it.', dict(re=21)],
    [6, CORE, 'atlas', 'Both swarms are up.\n- **accounts-055** keeps an account signed in while its token renews. In its second review.\n- **delivery-055** keeps messages in order. In review.\nNothing needs the owner yet.', dict(re=7, wait=2)],
    [9, 'atlas', CORE, 'The owner wants 0.5.5 ready to look at tonight. Which of your swarms can finish by then, and what is left out if they do not?', dict(id=7)],
    [9, 'accounts-055-coordinator', 'accounts-055-coder', 'Stop the cleanup. `renew()` loses the old token if the process ends before the new one is stored. Fix that first.', dict(kind='steer')],
    [11, 'accounts-055-reviewer-2', 'accounts-055-coordinator', 'Approved. I tried 40 renewals against a stopped clock and none signed the account out.'],
    [14, 'accounts-055-reviewer-1', 'accounts-055-coordinator', 'Changes requested, one finding.\n# Blocking\n`renew()` in `runtime_accounts/refresh.rs` removes the previous refresh token before the new one is written. If the process stops there, the account is signed out and only a new sign-in brings it back.\n# What I checked\n- Two renewals at once: only one reaches the provider.\n- A refused renewal keeps the old token.'],
    [7, 'delivery-055-reviewer-astra', 'delivery-055-coder', 'Approved with one note: name the queue in the log line, so two agents can be told apart.'],
    [18, 'delivery-055-coder', 'delivery-055-reviewer-neon', 'Ready to read: `fix/delivery-order`, 6 files. The risky part is the drain after a restart.'],
    [19, 'delivery-055-coder', 'delivery-055-reviewer-astra', 'Ready to read: `fix/delivery-order`, 6 files. The risky part is the drain after a restart.'],
    [24, SITE, 'atlas', 'Two install lines work today: Homebrew and the install script. Which one should the page show first?\nI would lead with Homebrew, since most readers are on a Mac.'],
    [30, 'github', TRIAGE, 'New issue: a message sent while an agent restarts arrives twice.', dict(link='agent-interface-core#431')],
    [34, 'accounts-055-coordinator', 'accounts-055-reviewer-2', 'Ready for review: `swarm/accounts-055`, 11 files. Please try to sign an account out by timing.'],
    [35, 'accounts-055-coordinator', 'accounts-055-reviewer-1', 'Ready for review: `swarm/accounts-055`, 11 files. Start with the token store.'],
    [38, CORE, 'delivery-055-coder', 'Messages to one agent can arrive out of order after a restart. Keep the order they were accepted in.\n- Work on `fix/delivery-order` from develop.\n- Add the failing test first.\n- Ask both reviewers before you report back.', dict(kind='brief', id=21)],
    [43, CORE, SITE, 'The 0.5.5 notes are ready to be put on the site. Leave out the account change until its swarm reports.', dict(wait=3)],
    [58, 'accounts-055-coder', 'accounts-055-coordinator', 'The change is committed as `b3c51ae` and all 312 tests of the crate pass.'],
    [66, 'accounts-055-coordinator', 'accounts-055-coder', 'The suite passes on Linux too. Go on with the change itself.'],
    [70, 'you', IFACE, 'The bottom row still feels crowded. Try it with one faint line and no counts on the right.', dict(doc='Quick views')],
    [75, 'accounts-055-coder', 'accounts-055-coordinator', 'The failing tests are committed, please run them. The design of item 3 is below for your information.\n1. Please run commit `03a9483b2` on the Linux host. It holds tests only, and nothing has been compiled yet.\n2. Run `cargo fmt` too, and send me the differences.\n# Expected to fail\n- `a_renewal_keeps_the_old_token_until_the_new_one_is_stored`\n- `a_second_renewal_waits_for_the_first`\n# Expected to pass\n- `a_refused_renewal_changes_nothing`'],
    [82, TRIAGE, CORE, 'It passes now. The runner had run out of disk, so nothing in the change was wrong.'],
    [84, CORE, TRIAGE, 'Please clear the old build folders on that machine and run it once more before we call it a failure.'],
    [87, TRIAGE, CORE, 'The full Linux suite failed twice on `linux-build-1`, both times while linking.'],
    [117, 'accounts-055-coder', 'accounts-055-coder', 'Continue from your handoff on `swarm/accounts-055`: tests are committed (`03a9483b2`, not yet compiled). Check the inbox first, then write the renewal change, then the rate limits, as separate commits.', dict(kind='restart')],
    [128, 'accounts-055-coordinator', 'accounts-055-coder', 'Item 1 is yours: keep an account signed in while its token renews. Tests first, then the change.'],
    [137, IFACE, IFACE, 'Continue with the merge of the redrawn views: the review is answered, the sweep is still to run.', dict(kind='restart')],
    [160, CORE, 'accounts-055-coordinator', 'Take issue 428: an account must stay signed in while its token renews.\n- One coder, two reviewers.\n- Two hours. Tell me at once if the provider limits get in the way.', dict(kind='brief')],
    [170, 'peer', 'Beacon', 'Could you share the notes on how the retry limits were chosen? We see the same limits here.'],
    [223, 'atlas', 'night-watch', 'Please list the agents that have not reported since this morning.', dict(bad=1)],
    [262, CORE, IFACE, 'The live usage numbers are ready on develop. The view can read them from `/api/usage/live`.'],
    [297, 'usage-machines-coder', IFACE, 'Usage now shows every machine, and both reviewers approved it.'],
    [314, 'usage-machines-reviewer', 'usage-machines-coder', 'Approved. Two machines with one name read as one; that is fixed in the last commit.'],
    [335, 'usage-machines-coder', 'usage-machines-reviewer', 'Ready to read: `feat/usage-machines`, 9 files.'],
    [388, IFACE, 'usage-machines-coder', 'Show usage for every machine, not only this one. The numbers come from Core; draw what is there and add nothing.', dict(kind='brief')],
    [412, 'p0-promotion-review-reviewer', CORE, 'Approved. Nothing blocks the move to main.'],
    [530, CORE, 'p0-promotion-review-reviewer', 'Read `main...develop` once more before it moves.', dict(kind='brief')],
    [560, CORE, 'atlas', 'Develop is ready to move to main. One more review reads it first.'],
    [612, 'atlas', CORE, 'What is left before develop can move to main?'],
    [640, 'you', 'atlas', 'Get develop onto main today.'],]
RETIRED = {f"{sw}-{r}": rt for sw, crew in DONE.items() for r, rt, _ in crew}
OTHERS = {"night-watch": "claude", **RETIRED}  # agents in the log but not on the roster, with their runtime
ID.update({name: hexid("agent", name) for name in OTHERS})
STRANGERS = dict(github="GitHub", peer="cool")
SNAP, OWNER = "shots-1", dict(kind="owner", id="owner", name="You", name_at_capture="You", attribution="operator_asserted", retired=False)


def actor(name):
    if name == "you":
        return OWNER
    if name in STRANGERS:
        who = STRANGERS[name]
        return dict(kind="unknown", id=None, name=who, name_at_capture=who, attribution="sender_claimed", retired=False)
    return dict(kind="agent", id=ID[name], name=name, name_at_capture=name, attribution="credential_bound", retired=name in RETIRED)


def message(n, m, frm, to, text, extra=None):
    x = extra or {}
    status, waited = "failed" if x.get("bad") else "delivered", x.get("wait", 0)
    iid, s, r, t, ok = f"{n + 1:032x}", actor(frm), actor(to), ago(m), status == "delivered"
    ev = lambda k, kind, time, outcome: dict(id=f"event:{n}:{k}", kind=kind, time=time, time_basis="recorded", outcome=outcome, attempt_id=None, source="core")
    life = [ev(1, "accepted", t, None)] + ([ev(2, "queued", t, "queued")] if waited else []) + [ev(3, "delivered" if ok else "failed", ago(m - waited), status)]
    replies = [dict(source_interaction_id=None, type="reply_to", target=dict(kind="interaction", id=f"{k + 1:032x}", artifact_kind=None, entry_id=None),
                    recorded_at=t, provenance="explicit_sender") for k, e in enumerate(LOG) if x.get("re") and len(e) > 4 and e[4].get("id") == x["re"]]
    return dict(id=iid, operation_id=iid, accepted_at=t, last_event_at=life[-1]["time"], kind=x.get("kind", "message"), sender=s, recipient=r, original_target=to,
                preview=text[:160], body=dict(level="full", text=text, reason=None, format="text"),
                status=dict(value=status, observed_at=life[-1]["time"], evidence="recorded delivery outcome", delivered=ok), attempt_count=1,
                attempts=dict(items=[dict(id=f"delivery:{n}", operation_id=iid, delivery_id=n + 1, queue_id=None, outcome=status, source="core",
                                          recorded_at=t, settled_at=life[-1]["time"])], next_cursor=None),
                lifecycle=dict(items=life, next_cursor=None), relations=replies, relations_truncated=False, conversation_entry=None,
                conversation=dict(supported=True, kind="interaction", artifact_id=iid, recipients=[a for a in (s, r) if a["kind"] == "agent"],
                                  reason=None, total=0, last_entry_at=None))


MESSAGES = sorted((message(n, *x) for n, x in enumerate(LOG)), key=lambda x: x["accepted_at"], reverse=True)
FRESH = {f"{n + 1:032x}" for n, x in enumerate(LOG) if len(x) > 4 and x[4].get("fresh")}  # served once MODE["fresh"]: what a refresh finds


def asked(q):
    since, until = q.get("since") or ago(420), q.get("until") or ago(0)
    lo, hi = when(since) or NOW - timedelta(hours=7), when(until) or datetime.now(timezone.utc)
    inside = [x for x in MESSAGES if (MODE["fresh"] or x["id"] not in FRESH) and lo <= when(x["accepted_at"]) <= hi]
    return since, until, inside


def coverage(since, until):
    return dict(since=since, until=until, as_of=until, capture_started_at=None, retained_from=None, body_retained_from=None,
                completeness="complete_within_declared_scope", reasons=[], declared_scope=["core_messages", "steers", "artifact_conversations", "owner_questions"],
                truncated=False, state_history="observed", quiet_scope="", message_intervals=[])


def summary(q, empty):
    since, until, inside = asked(q)
    items = []
    talked = {a["name"] for x in inside for a in (x["sender"], x["recipient"])}
    runtime = {**{r[0]: r[1] for r in ROSTER}, **OTHERS}
    for name in [] if empty else [r[0] for r in ROSTER] + [n for n in OTHERS if n in talked]:
        mine = [x for x in inside if ID[name] in (x["sender"]["id"], x["recipient"]["id"])]
        peers = {}
        for x in mine:
            other = x["recipient"] if x["sender"]["id"] == ID[name] else x["sender"]
            if other["id"] != ID[name]:  # a restart is the agent's own
                peers[other["id"] or other["name"]] = other
        sent = sum(x["sender"]["id"] == ID[name] for x in mine)
        items.append(dict(agent=actor(name), runtime=runtime[name], state=SEEN.get(name, [(0, "offline")])[-1][1], reason=None,
                          counts=dict(sent=sent, received=len(mine) - sent, not_delivered=sum(not x["status"]["delivered"] for x in mine)),
                          counterparties=list(peers.values()), latest=dict(id=mine[0]["id"], time=mine[0]["accepted_at"]) if mine else None, previous=None,
                          ticks=[dict(interaction_id=x["id"], direction="sent" if x["sender"]["id"] == ID[name] else "received", time=x["accepted_at"],
                                      time_basis="recorded", delivered=x["status"]["delivered"]) for x in mine],
                          ticks_truncated=False, conversation_supported=True))
    return dict(schema_version=1, snapshot=SNAP, conversation_supported=True, coverage=coverage(since, until), items=items)


def spans(q, empty):
    since, until, _ = asked(q)
    items = []
    for name, seen in SEEN.items():
        if q.get("agent_id") not in (None, ID[name]) or empty:
            continue
        for k, (m, state) in enumerate(seen):
            a, z = ago(m), ago(seen[k + 1][0]) if k + 1 < len(seen) else ago(0)
            items.append(dict(id=f"{name}-{k}", agent_id=ID[name], name_at_observation=name, since=a, until=z, state=state, reason=None,
                              first_observed_at=a, last_observed_at=z, observation_ids=[f"{name}-{k}"], basis="matching_samples", time_basis="observed", evidence=[]))
    cover = dict(since=since, until=until, retained_from=None, completeness="complete_within_declared_scope", reasons=[], max_sample_gap_seconds=60,
                 legacy_name_only_excluded=True, unknown_outside_returned_spans=True)
    return dict(schema_version=1, snapshot=SNAP, next_cursor=None, coverage=cover, items=items[:500])


# ---- skills and policies ----
def doc(title, lede, sections):
    out = [f"# {title}", "", lede, ""]
    for k, (head, points) in enumerate(sections, 1):
        out += [f"## {k}. {head}", "", f"Read this part before you {head.lower()}; it is short on purpose and each line is a rule, not advice.", ""]
        out += [f"- {p}" for p in points] + ["", "```sh", f"agent-interface {title.split()[0].lower()} check --step {k}", "```", ""]
    return "\n".join(out)


STEPS = [("Decide whether a Document is the right place", ["Long-lived, owner-visible work goes in a Document.", "A quick answer stays in chat.", "A table that grows goes in a Sheet."]),
         ("Write the first revision", ["Lead with the decision you need.", "Show the real diff inline, never a paraphrase.", "Keep **one** idea per section."]),
         ("Work through comments with the owner", ["Answer each comment where it was made.", "Resolve only what the owner agreed.", "Never rewrite history silently."]),
         ("Publish and retain", ["Name the revision after what changed.", "Link the Document from the plan node it serves.", "Keep the last three revisions readable."]),
         ("Hand over", ["Say what is open and who holds it.", "Point at the exact revision.", "Leave no private paths in the text."])]
SKILL_DOC = doc("Agent Interface Documents", "Authors, iterates on, and retains substantial user-facing HTML artifacts in Core Documents, including co-design "
                "workspaces, interactive reports, charts and inline JSON viewers.", STEPS * 2)
POLICY_DOC = doc("Working with requests", "How every persistent agent takes a request from the owner or another agent, keeps it visible, and closes it.",
                 [("Acknowledge a request", ["Answer within the turn it arrived.", "Restate what you will deliver."]),
                  ("Keep it visible", ["Every open request has a plan node.", "Waiting on someone is a dependency, not a note."]),
                  ("Ask before anything outward-facing", ["Pushes, releases and posts wait for a yes.", "A yes covers that action only."]),
                  ("Close it", ["Report the outcome faithfully.", "Say what was skipped and why."])] * 3)
SHARED = [("agent-interface-documents", ["all"]), ("agent-interface-sheets", ["all"]), ("history-cleanup-continuity", ["all"]), ("public-content-check", ["all"]),
          ("review-document", ["all"]), ("writing-project-instructions", ["all"]), ("writing-skills", ["all"]), ("outreach-writing", ["writer"]),
          ("research-methodology", ["writer"]), ("pre-publication-audit", ["coder"]), ("product-docs-and-releases", ["coder"]),
          ("swarm-rosters", ["coder", "agent:atlas", "agent:Beacon"]), ("release-video", ["agent:atlas"])]
CHIEF = [r[0] for r in ROSTER if not r[3].startswith("swarm")]
SKILLS = [dict(artifact_id=f"sk-{n}", name=n, path=n, error=None, tags=t, reaches=CHIEF if "all" in t else [r[0] for r in ROSTER if set(r[5]) & set(t)] or ["atlas"],
               description=f"{n.replace('-', ' ').capitalize()}: when to use it, and the steps an agent follows.") for n, t in SHARED]
POLICIES = [(n, s) for s, names in ((["all"], ["process-safety", "publishable-boundary", "agent-memory", "living-plans"]), (["persistent"], ["working-with-requests"]),
                                    (["role:orchestrator"], ["owner-decision-queue", "role-orchestrator"]), (["role:coordinator"], ["role-coordinator"]),
                                    (["role:main"], ["role-main"]), (["swarm-member"], ["swarm-common", "swarm-member"]), (["swarm-role:coder"], ["swarm-coder"]),
                                    (["rust"], ["coding-rust"]), (["coder"], ["coding-tests", "writing-public"]), ([], ["browser-research"])) for n in names]
VERSIONS = [("3", "v3", 12 * 60, "you"), ("2", "v2", 9 * 1440, "atlas"), ("1", "v1", 27 * 1440, "with the app")]
BASE = "Every agent starts with this.\n\nWho you are, where you work, and who you answer to.\n\n{shared_policy}\n"


def snapshot(rev, content):
    v = next(v for v in VERSIONS if v[0] == rev)
    return dict(revision_id=rev, label=v[1], created_at=ago(v[2]), changed_by=v[3], sha256=hashlib.sha256(content.encode()).hexdigest(), content=content)


def preview(name, empty):
    rt = next((r[1] for r in ROSTER if r[0] == name), "claude")
    home = dict(claude=".claude", codex=".codex", antigravity=".gemini")[rt]
    repo = {CORE: ["core-release", "core-store-migrations"], IFACE: ["desktop-visual-check"]}.get(name, [])
    user = dict(claude=["meeting-notes"], codex=["imagegen"]).get(rt, [])
    local = lambda path, n: dict(name=n, description=f"{n.replace('-', ' ').capitalize()}, kept beside the work.", path=f"{path}/{n}", error=None)
    return dict(runtime=rt, tags=[], store=None, skills=[], notices=[], user_directories=[f"/home/me/{home}/skills"],
                repository=[] if empty else [local(f"/home/me/ws/{name}/{home}/skills", n) for n in repo],
                user=[] if empty else [local(f"/home/me/{home}/skills", n) for n in user],
                runtime_skills=[] if empty or rt != "claude" else [dict(name=n, description=f"The CLI's own {n} skill.", origin=o, suppressed=None)
                                                                   for n, o in (("code-review", "builtin"), ("simplify", "builtin"), ("pdf", "plugin"))])


# ---- plans and usage (shapes as in the Plans and Usage examples) ----
def node(id, shown, title, **more):
    return dict(node_id=id, state=dict(done="done", now="active").get(shown, "queued"), shown_as=shown, title=title, **more)


def plan(name, directions, **more):
    return dict(author_id=ID[name], author_name=name, agent_name=name, revision_id="r", updated_at=ago(30), directions=directions, **more)


STEP = "Add direct executor unit test for Broker::Start membership_generation admission"
ASK = [dict(kind="decision", decision_id="d1", title="Which install line should the download page lead with?", state="open")]
CUT = "Cut the release branch once the swarms merge"
BRANCH = [dict(kind="plan_node", author_id=ID["harbor"], node_id="a2w1", agent_name="harbor", level="work", title=CUT, state="open")]
PUBLISH = "Publish the upgrade notes with the release"
NOTES = [dict(kind="plan_node", author_id=ID[CORE], node_id="c1w7", agent_name=CORE, level="work", title=PUBLISH, state="open")]


def core_plan(whole):
    w1 = node("c1w4", "now", "Complete #399 routine triage and Broker::Start admission unit tests", progress=dict(done=1, of=2),
              current_step=dict(node_id="s2", title=STEP, position=2, of=2), summary="Close the routine triage of #399 and prove admission in a unit test.")
    if whole:
        w1["steps"] = [node("s1", "done", "Verify #399 Git replacement protections and close it"), node("s2", "now", STEP, note="The test drives the executor directly.")]
    work = [node("c1w1", "done", "Read-only clean-session isolation and recovery trace across all CLIs"), w1,
            node("c1w7", "waiting_on_agent", PUBLISH, waits_on=BRANCH),
            node("c1w5", "next", "Implement Local Web Previews with 10-port contiguous ranges (#1632)", progress=dict(done=1, of=3)),
            node("c1w6", "outline", "Profile measured SessionStart latency gap (#1368)")]
    dirs = [node("c1d", "now", "Deliver the accounts and delivery swarms", work=work), node("c2d", "next", "Make the CLI reliable through upgrades", work=[])]
    more = dict(why=["The release is on hold behind one P0: a single-use refresh token shared by every agent on an account.",
                     "The fix lands on develop with proof on both platforms and an independent cross-provider review."], closed=dict(count=4, items=[], older=None))
    return plan(CORE, dirs, **(more if whole else {}))


FLEET = [plan(SITE, [node("a1d", "now", "Ship the January site", work=[node("a1w1", "waiting_on_you", "Get the owner's call on the install line", waits_on=ASK)])]),
         plan("harbor", [node("a2d", "now", "Release branch", work=[node("a2w1", "now", CUT)])]), core_plan(False),
         plan(TRIAGE, [node("a3d", "waiting_on_agent", "Release", work=[
             node("a3w1", "waiting_on_agent", "Package", waits_on=NOTES, steps=[]),
             node("a3w2", "waiting_on_agent", "Ship", waits_on=NOTES, steps=[])])]),
         plan(IFACE, [node("a5d", "now", "Refined interface", work=[node("a5w1", "now", "Build the four designed states")])]),
         plan("atlas", [node("a6d", "now", "Profiles", work=[node("a6w1", "next", "Fix profile terminal starting directories")])]),
         plan("Beacon", [node("a7d", "now", "Policies", work=[node("a7w1", "now", "Keep the plan help equal to the live templates")])])]


def span(id, minutes, used, resets):
    return dict(id=id, minutes=minutes, used_pct=used, resets_at=resets, disabled=False)


def account(id, rt, label, hint, groups, by, out=False):
    first = lambda win, f: next((w[f] for w in (groups[0]["windows"] if groups else []) if w["id"] == win), None)
    return dict(id=id, runtime=rt, label=label, origin="usage", hint=hint, week_start=at(-72), usage_by_agent=by,
                usage_coverage="unavailable" if out else "measured",
                quota=dict(state="signed_out" if out else "healthy", fresh=not out, observed_at=None if out else at(0), checking=False,
                           unavailable_reason="signed_out" if out else None, groups=groups, week_used_pct=first("week", "used_pct"),
                           week_resets_at=first("week", "resets_at"), session_used_pct=first("session", "used_pct"), session_resets_at=first("session", "resets_at")))


MEMBER = "accounts-055-coder"
USE = [("atlas", "ag", 14.0), ("Beacon", "ag", 3.0), (IFACE, "cc4", 21.0), (SITE, "cc4", 9.0),
       (CORE, "cc3", 2.0), (MEMBER, "cc3", 5.0), ("harbor", "cc4", None), (TRIAGE, "cx2", 19.0)]


def accounts(machine, empty):
    caps = dict(managed=True, managed_modes=["sandboxed", "unsandboxed"], caveats=[], sign_in=True, remote_sign_in=True,
                renew=dict(supported=True, reason=None), pin=True, quota=True, reason=None)
    by = lambda acc: [dict(registration_id=ID[a], agent=a, mode="sandboxed", share_pct=s) for a, x, s in USE if x == acc and s is not None]
    week = lambda used, hours: [dict(id="default", label=None, windows=[span("session", 300, used / 2, at(2)), span("week", 10080, used, at(hours))])]
    runtimes = [dict(runtime="antigravity", default_account_id="ag", capabilities=caps, items=[account("ag", "antigravity", "Antigravity CLI", "e\u2022\u2022\u2022@example.org", [
                    dict(id="gemini", label="Gemini", windows=[span("session", 300, 5.0, at(3)), span("week", 10080, 27.0, at(118))])], by("ag"))]),
                dict(runtime="claude", default_account_id="cc4", capabilities=caps, items=[
                    account("cc3", "claude", "Claude Code — Platform Engineering Team", "w\u2022\u2022\u2022@example.org", week(2.0, 142), by("cc3")),
                    account("cc4", "claude", "Claude Code 4", "p\u2022\u2022\u2022@example.org", week(34.0, 46), by("cc4")),
                    account("cc2", "claude", "Claude Code 2", None, [], [], out=True)]),
                dict(runtime="codex", default_account_id="cx2", capabilities=caps, items=[
                    account("cx2", "codex", "Codex 2", "p\u2022\u2022\u2022@example.org", week(38.0, 118), by("cx2")),
                    account("cx1", "codex", "Codex 1", "w\u2022\u2022\u2022@example.org", week(12.0, 92), by("cx1"))])]
    if MODE["missing"] and machine == FAR:  # CLIs it lacks: one installing, one that couldn't be, one not asked for
        lacks = dict(caps, managed=False, managed_modes=[], sign_in=False, remote_sign_in=False, reason="not_installed", remote_sign_in_reason="not_installed",
                     install=dict(supported=True, reason=None))
        failed = dict(state="failed", reason="download_failed", detail="curl: (6) Could not resolve host: chatgpt.com")
        for name, install in (("antigravity", dict(state="running")), ("codex", failed), ("opencode", None)):
            runtimes = [pool for pool in runtimes if pool["runtime"] != name]
            runtimes.append(dict(runtime=name, default_account_id=None, capabilities=lacks, install=install, items=[]))
    for pool in runtimes:
        pool.update(auto_switch=None, last_default_switch=None)
        if pool["runtime"] == "claude":
            pool.update(auto_switch=dict(used_pct=95, next_account_id="cc3"),
                        last_default_switch=dict(at=ago(24), from_account_id="cc3", to_account_id="cc4",
                                                 used_pct=None, by="agent", agent="atlas"))
        elif pool["runtime"] == "codex":
            pool["last_default_switch"] = dict(at=ago(48), from_account_id="cx1", to_account_id="cx2",
                                               used_pct=None, by="owner", agent=None)
    rows = [dict(registration_id=ID[a], agent=a, runtime=next(r[1] for r in ROSTER if r[0] == a), mode="sandboxed", live_mode="sandboxed", mode_pending_until_restart=False,
                 next_account_source="default",
                 binding="managed", pinned_account_id="cc3" if a == CORE else None, effective_account_id=x, next_account_id=x, pending_until_restart=False) for a, x, _ in USE]
    for row in rows:
        if row["agent"] == CORE:
            row["next_account_source"] = "pin"
        elif row["agent"] == MEMBER:
            row.update(next_account_source="swarm_initiator", next_account_from=dict(registration_id=ID[CORE], agent=CORE))
    return dict(schema_version=1, contract_version=3, machine=machine, machine_name=MNAME, revision=12, config_revision=7, attention_count=1,
                runtimes=[] if empty else runtimes, agents=[] if empty else rows)


def find_node(nodes, id):
    for n in nodes or []:
        hit = n if n["node_id"] == id else find_node(n.get("work") or n.get("steps"), id)
        if hit:
            return hit


# ---- the provider ----
FAIL = dict(activity=("/api/agents/states", "/api/agents"), interactions=("/api/interactions/summary",), access=("/api/agents",), skills=("/api/skills",),
            policies=("/api/policies",), plans=("/api/agent-plans",), usage=("/api/runtime-accounts",), team=("/api/agents",), reviews=("/api/reviews",),
            github=("/api/agents",))
# What Core might say of the tools for GitHub: one line that a restart doesn't cure, one that it does.
TOOLS = [dict(name="git", restart=False, message="Agents here can't use Git yet: the one at /opt/example/version-manager/installed-programs/"
              "versions-kept-side-by-side/current/shims/bin/git starts another program. Put that program's own folder first in "
              "your PATH, then run `agent-interface service install` in a new terminal."),
         dict(name="gh", restart=True, message="The GitHub CLI came after the service had started. It is found once the service restarts.")]
GITHUB = {"/api/github/identity": "github_identity/fixtures/github-identity-connected.json",
          "/api/github/bot-setup": "github_setup/fixtures/github-bot-setup-connected.json"}


def answer(path, q, served):
    """(status, body) for GET `path`: one view's data, empty for that view in MODE['empty'], else an empty list."""
    p = path.strip("/").split("/")
    empty = lambda view: MODE["empty"] and MODE["view"] == view
    if path == "/health":
        return 200, dict(status="ok", version="0.5.9", **(dict(tools_missing=TOOLS) if MODE["view"] == "github" else {}))
    if path in GITHUB and MODE["view"] == "github":
        return 200, json.loads((ROOT / "crates/roster/src/profiles" / GITHUB[path]).read_text())
    if path == "/api/profile":
        return 200, dict(served, display_name="Work", core_version="0.5.9", home=True, machine=dict(id=LOCAL, name=MNAME),
                         capabilities=["review_runs_v1", "runtime_extras_v1", "development_access_v1", "runtime_skills_v1", "swarm_access_v1", "default_account_switch_v1"])
    if path == "/api/profile/home":
        return 404, dict(detail=dict(code="not_found", message="the API has no such route"))
    if path == "/api/agents":
        return 200, dict(items=[] if empty("team") or empty("access") or empty("activity") else agents())
    if path == "/api/agents/states":
        since = when(q.get("since")) or NOW - timedelta(days=30)
        items = [] if empty("activity") else [s for s in STATES if q.get("agent") in (None, s["agent"]) and when(s["at"]) >= since]
        return 200, dict(items=items[:int(q.get("limit", 500))], has_more=False)
    if len(p) == 4 and p[:2] == ["api", "agents"] and p[3] == "access":
        role, sup, repo = next(((r[3], r[4], r[6]) for r in ROSTER if r[0] == p[2]), ("main", None, ""))
        return 200, access(p[2], role, sup, repo, detail=True)
    if len(p) == 4 and p[:2] == ["api", "agents"] and p[3] == "inspect":
        return 200, dict(name=p[2], description=PURPOSE.get(p[2], ""))
    if len(p) == 4 and p[:2] == ["api", "agents"] and p[3] == "instructions":
        return 200, dict(name=p[2], runtime="claude", enabled=True, notices=[], sources=[dict(name="base", kind="base", path=None, scope="base", applied=True,
                                                                                               text=BASE, size=dict(bytes=len(BASE), tokens=len(BASE) // 4))])
    if path == "/api/swarms":
        return 200, dict(items=[] if empty("activity") else SWARMS)
    if path == "/api/reviews":
        return 200, dict(items=[] if empty("reviews") or empty("activity") else [{k: v for k, v in r.items() if k not in DETAIL_ONLY} for r in REVIEWS], next_before=None)
    if len(p) == 3 and p[:2] == ["api", "reviews"]:
        return next(((200, r) for r in REVIEWS if r["review_id"] == p[2]), (404, {}))
    if path == "/api/command-runs":
        return 200, dict(items=[] if empty("activity") else [r for r in RUNS if q.get("agent") in (None, r["agent"])][:int(q.get("limit", 200))], next_before=None)
    if path == "/api/browsers":
        return 200, dict(items=BROWSERS)
    if len(p) == 3 and p[:2] == ["api", "browsers"]:
        return next(((200, dict(browser=b, sites=SITES, sites_revision=b["sites_revision"],
                                  signed_in_to=[dict(domain=site, account=site, note=None) for site in b["signed_in_to"]])) for b in BROWSERS if b["id"] == p[2]), (404, {}))
    if len(p) == 4 and p[:2] == ["api", "browsers"] and p[3] == "sessions":
        items = [dict(id=i, agent=who, started_at=ago(a), ended_at=ago(z), tabs=3, waited=0, summary="")
                 for i, (who, a, z) in sorted(enumerate([] if empty("activity") else BSESS.get(p[2], [])), key=lambda s: s[1][1])]  # newest first
        return 200, dict(items=items[:int(q.get("limit", 100))], has_more=False, next_before=None)
    if path == "/api/browser-requests":
        return 200, dict(items=[dict(id="req-1", agent=SITE, machine=LOCAL, url="https://dash.example.com/", host="dash.example.com", state="pending",
                                     reason="Deploy the January site preview", created_at=ago(12))])
    if path == "/api/interactions/summary":
        return 200, summary(q, empty("interactions"))
    if path == "/api/interactions/state-spans":
        return 200, spans(q, empty("interactions"))
    if path == "/api/interactions":
        since, until, inside = asked(q)
        mine = [] if empty("interactions") else [x for x in inside if q.get("agent_id") in (x["sender"]["id"], x["recipient"]["id"])]
        return 200, dict(schema_version=1, items=mine, next_cursor=None, snapshot=SNAP, coverage=coverage(since, until))
    if len(p) == 3 and p[:2] == ["api", "interactions"]:
        return next(((200, dict(x, schema_version=1)) for x in MESSAGES if x["id"] == p[2]), (404, {}))
    if path == "/api/skills":
        return 200, dict(store="~/.agent-interface/skills", items=[] if empty("skills") else SKILLS, total=len(SKILLS))
    if len(p) == 4 and p[:3] == ["api", "skills", "preview"]:
        return 200, preview(p[2], empty("skills"))
    if path == "/api/policies":
        items = [dict(name=n, path=n, artifact_id=f"pol-{n}", latest_revision_id="3", scopes=s, built_in=True, has_default=True) for n, s in POLICIES]
        return 200, dict(items=[] if empty("policies") else items, total=len(items))
    if len(p) >= 4 and p[0] == "api" and p[1] in ("skills", "policies") and p[3] == "versions":
        content = SKILL_DOC if p[2] == "sk-agent-interface-documents" else POLICY_DOC if p[2] == "pol-working-with-requests" else \
            f"# {p[2][3:].replace('-', ' ').capitalize()}\n\nA short body: what it asks of an agent, in three lines.\n\n- One.\n- Two.\n"
        if len(p) == 5:
            return 200, snapshot(p[4], content)
        rows = [dict(revision_id=r, label=l, created_at=ago(m), changed_by=b) for r, l, m, b in VERSIONS]
        return 200, dict(items=rows[:int(q.get("limit", 25))], has_more=False, next_before_id=None)
    if path == "/api/amendments":
        return 200, dict(items=[] if empty("policies") else [dict(name=n, runtime=n, model=None, built_in=True) for n in ("claude", "codex")], total=2)
    if len(p) == 3 and p[:2] == ["api", "amendments"]:
        return 200, dict(name=p[2], text=f"Messages to a {p[2]} agent may arrive as pasted text; read them as the owner's words.\n")
    if path == "/api/agent-plans":
        return 200, dict(plans=[] if empty("plans") else FLEET)
    if len(p) == 3 and p[:2] == ["api", "agent-plans"]:
        return next(((200, core_plan(True) if p[2] == ID[CORE] else x) for x in FLEET if x["author_id"] == p[2]), (404, {}))
    if len(p) == 5 and p[:2] == ["api", "agent-plans"] and p[3] == "nodes":
        found = find_node((core_plan(True) if p[2] == ID[CORE] else next((x for x in FLEET if x["author_id"] == p[2]), {})).get("directions"), p[4])
        return (200, dict(author_id=p[2], revision_id="r", node=found)) if found else (404, {})
    if path == "/api/profile/machines":
        machines = [dict(id=LOCAL, name=MNAME, home=True, state="online"), dict(id=FAR, name="mac-mini", home=False, state="online")]
        return 200, dict(items=machines, machines=machines)
    if path == "/api/runtime-accounts":
        return 200, accounts(q.get("machine") or LOCAL, empty("usage"))
    if path.startswith("/api/runtime-accounts/sign-ins/"):
        return next(((200, one) for one in WAITING.values() if one["id"] == p[-1]), (404, {}))
    if path in ("/api/runtime-accounts/alerts", "/api/runtime-accounts/attention"):
        return 200, dict(revision=1, items=[], alerts=[])
    if path == "/api/profile/auth-migration":
        return 200, dict(revision=1, entries=[])
    if path.startswith("/api/conversations") or path in ("/api/stream", "/api/cleanup-notices"):
        return 404, {}
    if path == "/api/ssh-identities":
        keys = [dict(type="ssh-ed25519", fingerprint=f"SHA256:EXAMPLEKEY{n}", label=name) for n, name in ((1, "work-laptop"), (2, "release-key"))]
        return 200, dict(machine=LOCAL, machine_name=MNAME, platform="linux", client_version="OpenSSH_10.6p1", client_supported=True, agent="ready", identities=keys)
    return 200, dict(items=[], has_more=False, next_cursor=None, next_before=None, requests=[], runs=[], browsers=[], sign_ins=[], total=0)


# The requests that are answered, since forms only go on after them: what a server is, and a
# sign-in that is done at once, to an account that is there already, or one that waits.
SERVER = "me@linux-build-3"
POSTED = {"/api/ssh-destinations/check": dict(machine=LOCAL, machine_name=MNAME, requested=SERVER, host="linux-build-3", port=22, user="me", known_host="new",
                                              host_keys=[dict(type="ssh-ed25519", fingerprint="SHA256:EXAMPLEHOSTKEY3")], profile_machine=None),
          "/api/runtime-accounts/sign-ins": dict(machine=LOCAL, id="sign-in-1", runtime="claude", account_id="cc3", state="signed_in", next_action="none", outcome="added")}
# An example page whose address is longer than its line, as a real one is.
PAGE = "https://example.org/login?state=" + "0123456789abcdef" * 16
WAITING = {rt: dict(machine=LOCAL, id=f"waiting-{rt}", runtime=rt, account_id=None, state="waiting", url=PAGE, expires_at=at(1), error=None, **asks) for rt, asks in (
    ("claude", dict(next_action="paste_into_app", user_code=None, code_format="code_with_state")), ("codex", dict(next_action="enter_on_site", user_code="EXAMPLE-ONLY")))}


with tempfile.TemporaryDirectory(prefix="ai-views-") as d:
    root = Path(d)
    env, served, socket_path = prepare_profile_env(root, settings_prefix=f'theme = "{THEME}"\n[status_row]\noff = []\n')
    # A sign-in's page opens nowhere: a browser would take the keys.
    opener = root / ".local/bin/xdg-open"
    opener.write_text("#!/bin/sh\n")
    opener.chmod(0o755)
    requests = []

    class Provider(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            path, _, query = self.path.partition("?")
            q = {k: v[0] for k, v in parse_qs(query).items()}
            try:
                status, body = answer(unquote(path), q, served)
            except Exception as error:  # a fixture bug answers 500 and shows in the log instead of hanging the read
                print("provider error", self.path, repr(error))
                if not MODE["fail"]:
                    BROKEN.append(self.path)
                status, body = 500, dict(detail=dict(code="fixture", message=repr(error)))
            if MODE["fail"] and path in FAIL.get(MODE["view"], ()):
                status, body = 500, dict(detail=dict(code="internal", message="Shot: the provider fails this read on purpose."))
            send_json(self, status, body)

        def do_POST(self):  # never change state: every write is refused and logged
            requests.append(f"{self.command} {self.path}")
            known = POSTED.get(self.path.partition("?")[0])
            if known:
                sent = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                if MODE["waiting"] and known.get("id") == "sign-in-1":
                    known = WAITING[json.loads(sent)["runtime"]]
                return send_json(self, 200, known)
            if self.path.endswith("/swarm-access"):  # for the folder just typed, else for a saved one
                sent = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                folder = "/srv/notes" if b"/srv/notes" in sent else "/home/me/ws/handbook"
                return send_json(self, 403, dict(detail=dict(code="outside_workspace_root", message=OUTSIDE % folder)))
            send_json(self, 404, {})

        do_PUT = do_PATCH = do_POST

        def do_DELETE(self):
            if "/sign-ins/waiting-" not in self.path:
                return self.do_POST()
            requests.append(f"{self.command} {self.path}")
            self.send_response(204)  # a sign-in that waited is cancelled
            self.end_headers()

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)
    leaf = dict(id="000000000003", agent=None, view="reports")
    model = dict(version=2, focus=False, selected="000000000001", workspaces=[
        dict(id="000000000001", name="Fixture", profile_id=served["profile_id"], selected="000000000002",
             tabs=[dict(id="000000000002", name="Fixture tab", focus=leaf["id"], tree=leaf)])])
    library = write_library(root, model)

    try:
        with window_manager(env, OUT), open_window(ROOT, env, library, OUT, (W, H)) as ui:
            def click(word, last=False, tries=10, **part):
                """By default right of the navigation panel, whose agent rows must never be clicked, and above the status row."""
                part = part or dict(min_x=280, max_y=ui.size[1] - 40)
                return ui.click(word, last=last, tries=tries, **part)

            def scroll(times=8):
                ui.scroll(int(ui.size[0] * 0.7), ui.size[1] // 2, times=times)

            taken = {}

            def shot(view, name, **how):
                taken[view] = taken.get(view, 0) + 1
                ui.shot(f"{view}/{taken[view]:02}-{name}", **how)

            def label(view):
                return "Access" if view == "github" else view.capitalize()

            def reopen(view, close=True):
                """Close the view (Escape) and open it from the status row; wait for a fresh read of its main endpoint."""
                if view == "connections":
                    # Not in the status row: Jump opens it in the empty pane, once. Without an update stream here the app
                    # reads no connection, so the page says that it is unavailable and offers its sample data.
                    if close:
                        return True
                    ui.key("ctrl+shift+k")
                    ui.command("xdotool", "type", "--delay", "40", "connections")
                    ui.poll(lambda: ui.find("Connections", max_x=W // 2, max_y=H // 2), 20)  # Jump's result
                    ui.key("Return")
                    return ui.wait("Preview", tries=30, min_x=280, max_y=H - 40)
                if close:
                    for _ in range(2):  # a second Escape only if the first gave a field's keys back
                        ui.key("Escape")
                        if not ui.find(label(view), min_x=280, max_y=ui.size[1] - 40):
                            break
                mark = len(requests)
                if not click(label(view), last=True, tries=30, min_x=ui.size[0] // 2, min_y=ui.size[1] - 40):
                    return False
                if view == "reviews":  # shown only after a failed read
                    again = ui.find("Try", min_x=280, max_y=ui.size[1] - 40)
                    if again:
                        ui.click_on(again)
                if not ui.poll(lambda: any(r.partition("?")[0] == FAIL[view][0] for r in requests[mark:]), 45):
                    print("no fresh read for", view)
                time.sleep(3)
                return True

            # ---- what to do inside each view once it shows its data ----
            def activity(v):
                if click(CORE):
                    shot(v, "core-open")
                    for word in ("Reviews", "Browser", "Runs"):
                        click(word, tries=3)
                    shot(v, "core-reviews-browser-runs")
                if click("hour", tries=3):
                    time.sleep(3)
                    shot(v, "last-hour")
                if click("days", tries=3):
                    time.sleep(4)
                    shot(v, "seven-days")
                click("Today", tries=3)

            def interactions(v):
                if click(CORE):
                    shot(v, "core")
                    if click("Anyone", tries=5):
                        shot(v, "counterparty-menu")
                        click("Anyone", last=True, tries=3)  # the one chosen already: it only closes the menu
                if click("Expand", tries=5):
                    shot(v, "burst-expanded")
                if click("arrive", tries=5):  # the brief to the delivery swarm
                    shot(v, "brief")
                # An open message leaves the rows only their first words.
                if click("Round", tries=5):  # the accounts swarm's round-2 report, with a list
                    shot(v, "open-message")
                if click("Sent", tries=3):
                    shot(v, "sent-only")
                    click("Both", tries=3)
                MODE["fresh"] = True  # two messages arrive; the view's next refresh (every 20 s) offers them
                time.sleep(25)
                shot(v, "new-waiting")

            def widened_sidebar(v, name):
                def drag(start, end):
                    y = str(ui.size[1] // 2)
                    ui.command("xdotool", "mousemove", "--window", ui.id, str(start), y, "mousedown", "1")
                    for x in ((start + end) // 2, end):
                        ui.command("xdotool", "mousemove", "--window", ui.id, str(x), y)
                        time.sleep(0.5)
                    ui.command("xdotool", "mouseup", "1")

                drag(270, 370)
                shot(v, name)
                if v == "access":  # all three authority rows below the agent
                    ui.resize(640, 700)
                    shot(v, "core-tall-wide-sidebar")
                    ui.resize(640, 420)
                drag(370, 270)

            def access_view(v):
                if click(CORE):
                    shot(v, "core")
                    ui.resize(640, 420)
                    shot(v, "core-small")
                    widened_sidebar(v, "core-small-wide-sidebar")
                    ui.resize(W, H)
                    if click("Folders", tries=5):
                        shot(v, "folders-open")
                    if click("Docker", tries=3):
                        shot(v, "docker-ssh-open")
                        # A server looked up, its key compared and one of mine chosen; the sign-in is never given.
                        if click("server", tries=5) and ui.wait("Enter", min_x=280):
                            ui.command("xdotool", "type", "--delay", "40", SERVER)
                            ui.key("Return")
                            # The keys stand last, maybe below what the pane shows.
                            ui.poll(lambda: ui.find("release-key", min_x=280) or scroll(2), 40)
                            if click("release-key", tries=5) and click("compared", tries=5):
                                shot(v, "ssh-key-form")
                            scroll(20)  # its buttons stand last
                            click("Cancel", tries=3)
                    scroll(20)  # the last row of all, below what the pane shows at once
                    shot(v, "swarms-closed")
                    if click("Swarm", tries=5):  # the row's own label: its heading is in capitals
                        scroll(20)
                        shot(v, "swarms-open-end")
                        ui.scroll(int(ui.size[0] * 0.7), ui.size[1] // 2, up=True, times=3)
                        shot(v, "swarms-open-top")
                        ui.resize(900, 800)
                        scroll(20)
                        shot(v, "swarms-narrow-end")
                        ui.scroll(int(ui.size[0] * 0.7), ui.size[1] // 2, up=True, times=3)
                        shot(v, "swarms-narrow-top")
                        ui.resize(W, H)
                        scroll(20)
                        # The repository's Read, left of the level it has: Read + issues, whose first word is the same.
                        mark, level = len(requests), ui.find("issues", min_x=280, max_y=ui.size[1] - 40)
                        if level:
                            ui.click_at(level["left"] - 85, ui.middle(level)[1])
                            scroll(20)
                            shot(v, "swarms-control-refused")
                        if not any(r.startswith("PUT ") for r in requests[mark:]):
                            print("missing a refused control")
                        if click("Add", tries=5):
                            ui.command("xdotool", "type", "--delay", "40", "/srv/notes")
                            ui.key("Return")
                            scroll(20)
                            shot(v, "swarms-form-refused")
                            ui.key("Escape")
                    if click("atlas", tries=5):
                        scroll(20)
                        shot(v, "swarms-empty-closed")
                        if click("Development", tries=5):
                            shot(v, "development-unsandboxed")
                            click("Development", tries=3)
                        if click("Swarm", tries=5):
                            scroll(20)
                            shot(v, "swarms-empty")
                    if click("harbor", tries=5) and click("Manages", tries=5):
                        shot(v, "team-by-place")
                if click("Bulk", tries=5):  # opens the form only; Apply is never pressed
                    shot(v, "bulk-edit")
                    click("Close", tries=3)
                if click("Unsandboxed", tries=3):
                    shot(v, "filter-unsandboxed")
                    click("All", tries=3)
                if click("Browsers", tries=3):
                    shot(v, "browsers-tab")
                    scroll(20)
                    shot(v, "browsers-tab-end")
                    click("Agents", tries=3)

            def tabs(*names):
                """Where a view's tabs are, read while it shows its data: beside an
                empty or an open list the same small words are often not read."""
                found = {}

                def read():
                    for word in ui.words(min_x=280, max_y=ui.size[1] - 40):
                        found.update({name: word for name in names if name not in found and ui.matches(word, name)})
                    return len(found) == len(names)
                ui.poll(read, 20)
                for name in names:
                    if name not in found:
                        print("missing", name)
                return found

            def skills(v):
                at = tabs("Shared", "Repository", "User-level", "Runtime")
                if click("agent-interface-documents"):
                    shot(v, "long-body")
                    scroll(12)
                    shot(v, "long-body-scrolled")
                for seg in ("Repository", "User-level", "Runtime"):
                    if seg in at:
                        ui.click_on(at[seg])
                        shot(v, seg.lower())
                if "Shared" in at:
                    ui.click_on(at["Shared"])

            def policies(v):
                if click("Edit", tries=3):  # the editor on the open policy; Cancel leaves it, nothing is saved
                    shot(v, "edit")
                    click("Cancel", tries=3)
                if click("Versions", tries=3):  # a read; Delete and Restore are never pressed
                    shot(v, "versions")
                    if click("Read", tries=5):
                        shot(v, "earlier-version")
                    click("Back", tries=3)
                if click("working-with-requests"):
                    shot(v, "long-body")
                    scroll(12)
                    shot(v, "long-body-scrolled")
                if click("anyone", tries=3):
                    shot(v, "given-to-menu")
                    click("anyone", last=True, tries=3)

            def plans(v):
                # Both waiting labels and the dependency link in one narrow view.
                ui.resize(640, H)
                scroll(3)  # past the agents waiting for you
                if click("Package"):
                    shot(v, "waiting-narrow")
                    ui.key("Escape")
                ui.resize(W, H)
                ui.scroll(W // 2, H // 2, up=True)
                if click("Complete"):
                    time.sleep(2)
                    shot(v, "open")
                    why = click("going", tries=5)
                    if why:
                        shot(v, "why")
                        click("going", tries=5)
                        # The step, not the same words in the row above.
                        if click("membership_generation", tries=3, min_x=280, min_y=why["top"], max_y=ui.size[1] - 40):
                            shot(v, "step")
                # The cards in the navigation panel: of a swarm's agent, which has no plan, and of one that has.
                for name, word in (("card-swarm-agent", "coder"), ("card-agent", CORE)):
                    row = ui.poll(lambda: ui.find(word, max_x=270, min_y=ui.size[1] // 2), 10)
                    if row:
                        x, y = ui.middle(row)
                        ui.command("xdotool", "mousemove", "--window", ui.id, str(x), str(y))
                        time.sleep(2)
                        shot(v, name, rest=False)
                    else:
                        print("missing", word)

            def go_on():
                """Press the sign-in's main button, right of Cancel: OCR misses words on a filled button."""
                cancel = ui.wait("Cancel", last=True, min_x=280, max_y=ui.size[1] - 40)
                if cancel:
                    ui.click_at(cancel["left"] + cancel["width"] + 60, ui.middle(cancel)[1])
                return cancel

            def usage(v):
                at = tabs("Accounts", "Agents")
                if click("CLI"):
                    shot(v, "account-open")
                    click("CLI")
                if "Agents" in at:
                    ui.click_on(at["Agents"])
                    shot(v, "agents")
                    ui.resize(900, 800)
                    shot(v, "agents-narrow-900")
                    ui.resize(W, H)
                    # The menu of the agent with an account of its own, the pointer on another one.
                    bottom = ui.size[1] - 40
                    row = ui.wait(CORE, min_x=280, max_x=W * 2 // 3, max_y=bottom)
                    if row and ui.click("Claude", min_x=row["left"] + row["width"], min_y=row["top"] - 14, max_y=row["top"] + row["height"] + 14):
                        if ui.hover("Always", last=True, min_x=280, max_y=bottom):
                            shot(v, "account-menu", rest=False)
                        ui.key("Escape")
                    if click("Same"):
                        if ui.hover("Always", last=True, min_x=280, max_y=bottom):
                            shot(v, "inherited-menu", rest=False)
                        ui.key("Escape")
                if "Accounts" in at:
                    ui.click_on(at["Accounts"])
                    machine = click("This", tries=5)  # "This machine", over the menu it opens
                    if machine:
                        left, foot = machine["left"], machine["top"] + machine["height"]
                        if ui.hover("mac-mini", min_x=left - 30, max_x=left + 330, min_y=foot + 10, max_y=foot + 300):
                            shot(v, "machines-menu", rest=False)
                        ui.key("Escape")
                    # Who uses an account just added, one agent ticked; nothing is applied.
                    heading = click("Add", tries=5) and ui.wait("SIGN", last=True, min_x=280)
                    if heading:
                        left, foot = heading["left"], heading["top"] + heading["height"]
                        if click("Claude", min_x=left - 10, max_x=left + 150, min_y=foot) and go_on() and click("Assign"):
                            if click(SITE, tries=5):
                                shot(v, "sign-in-users")
                        ui.key("Escape")

            def team(v):
                for seg in ("Tag", "Machine"):
                    if click(seg, tries=3):
                        shot(v, f"by-{seg.lower()}")
                click("Lead", tries=3)

            def reviews(v):
                if click("answer", tries=3) or click("Completed", tries=3):
                    shot(v, "captured-answer")
                    ui.key("Escape")
                else:
                    print("missing the captured review")
                if click("Changes"):
                    shot(v, "review-open")
                    scroll()
                    shot(v, "review-findings")
                    click("Reviews", tries=3)

            def connections(v):
                # "Connect a profile" took the keys over from "Preview", and OCR misses words on a filled button. With
                # nothing typed the request cannot be sent, so the form's button is off.
                ui.key("Return")
                ui.wait("Their", tries=5, min_x=280)
                shot(v, "connect-form")
                ui.key("Escape")

            def github(v):  # the tools stand above the rest of its tab
                restart = click("Restart", last=True)
                if restart and ui.wait("Not", min_x=280):
                    shot(v, "restart-asks")
                    # Left of Not now: OCR misses words on a filled button. The app finds the stand-in for Core's program
                    # first, which knows no such command.
                    no = ui.find("Not", min_x=280)
                    ui.click_at(no["left"] - 60, ui.middle(no)[1])
                    if not ui.wait("Copy", min_x=280):
                        print("missing the failed restart")
                    shot(v, "restart-failed")

            ACTIONS = dict(activity=activity, interactions=interactions, access=access_view, skills=skills, policies=policies,
                         plans=plans, usage=usage, team=team, reviews=reviews, connections=connections, github=github)
            # Before the default shot: a normal policy, not the base brief the empty view left open; and the
            # app's own sample data in place of the connections it cannot read.
            PREP = dict(policies=lambda v: click("process-safety", tries=5), connections=lambda v: click("Preview"),
                        github=lambda v: click("GitHub"))

            def waiting(v):  # the sample's connected profile opens on the message that waits for review
                if click("Harbor", tries=5):
                    ui.wait("Waiting", tries=5, min_x=280)
                    shot(v, "waiting")

            def signing_in(v):  # waits for the person, with the page's address: a code to bring back, and one to enter there
                MODE["waiting"] = True
                for name, rt in (("Claude", "claude"), ("Codex", "codex")):
                    heading = click("Add", tries=5) and ui.wait("SIGN", last=True, min_x=280)
                    if not heading:
                        break
                    left, foot = heading["left"], heading["top"] + heading["height"]
                    if click(name, min_x=left - 10, max_x=left + 150, min_y=foot) and go_on() and ui.wait("opened", min_x=280):
                        shot(v, f"sign-in-{rt}")
                        if click("address", last=True):
                            shot(v, f"sign-in-{rt}-copied")
                        ui.resize(640, 420)
                        shot(v, f"sign-in-{rt}-small")
                        ui.scroll(ui.size[0] // 2, ui.size[1] // 2, times=40)
                        shot(v, f"sign-in-{rt}-small-end")
                        ui.resize(W, H)
                    ui.key("Escape")
                MODE["waiting"] = False
                MODE["missing"] = True  # CLIs the other machine lacks, and the card of one of them
                heading = click("Add", tries=5) and ui.wait("SIGN", min_x=280)  # above the machines
                if heading and click("mac-mini", last=True, min_x=heading["left"] - 10, min_y=heading["top"]) and ui.wait("Install", min_x=280):
                    shot(v, "install")
                    ui.resize(640, 420)
                    shot(v, "install-small")
                    ui.scroll(ui.size[0] // 2, ui.size[1] // 2, times=40)
                    shot(v, "install-small-end")
                    ui.resize(W, H)
                ui.key("Escape")
                MODE["missing"] = False

            def small_github(v):  # the smallest window: the lines whole, the button below its own
                ui.resize(640, 420)
                shot(v, "small")
                widened_sidebar(v, "small-wide-sidebar")
                ui.scroll(ui.size[0] // 2, ui.size[1] // 2, times=3)
                shot(v, "small-lower")
                ui.resize(W, H)

            def small_head(v):  # the smallest window, for the tabs beside the title
                ui.resize(640, 420)
                shot(v, "small")
                ui.resize(W, H)

            def small_skills(v):  # and with a skill open beside the shelves
                small_head(v)
                if click("agent-interface-documents"):
                    ui.resize(640, 420)
                    shot(v, "small-open")
                    ui.resize(W, H)

            # After the narrow shot, so that the ones before keep their numbers.
            LAST = dict(connections=waiting, usage=signing_in, github=small_github, activity=small_head,
                        interactions=small_head, access=small_head, skills=small_skills)

            ui.shot("00-main")
            for v in CHOSEN:
                # Error first, so the view's first read fails as on a fresh open; then empty; then its data.
                MODE.update(view=v, fail=True, empty=False)
                if not reopen(v, close=False):
                    continue
                shot(v, "error")
                # Interactions would keep the empty window until new messages are accepted, and
                # Connections has only its error and its sample data here. Access is empty in its own pictures.
                MODE.update(fail=False, empty=v not in ("interactions", "connections", "github"))
                if MODE["empty"]:
                    reopen(v)
                    shot(v, "empty")
                MODE.update(empty=False)
                reopen(v)
                PREP.get(v, lambda _: None)(v)
                shot(v, "default")
                ACTIONS[v](v)
                ui.resize(900, 800)
                shot(v, "narrow-900")
                ui.resize(W, H)
                LAST.get(v, lambda _: None)(v)
                ui.key("Escape")
            if "usage" in CHOSEN:
                ui.key("ctrl+comma", settle=3)
                page = ui.click("Profiles", tries=30)
                if page and ui.click("Work", tries=20, min_x=page["left"] + page["width"]):
                    ui.still()
                    for _ in range(8):
                        if ui.find("Assign", min_y=110):
                            shot("usage", "profile-accounts")
                            break
                        ui.scroll(W // 2, H // 2, times=3)
                    else:
                        print("missing Assign accounts in Profiles")
            print("done")
    finally:
        (OUT / "requests.json").write_text(json.dumps(requests, indent=2))
        server.shutdown()
        server.server_close()

if BROKEN:  # a broken fixture must not pass as good pictures
    sys.exit(f"provider errors on {len(BROKEN)} reads, first {BROKEN[0]}")
