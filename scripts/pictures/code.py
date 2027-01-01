#!/usr/bin/env python3
"""Shoot the Code repositories list and opened repository views under Xvfb.

Usage: xvfb-run -a -s "-screen 0 1800x1200x24" dbus-run-session \
         python3 code.py ROOT OUT VIEW [THEME] [WIDTH HEIGHT]
VIEW: - for these, typing for a file that is typed in and its unsaved text, undo for the button
that puts one change back, asking for the chat about the code, in windows of its own sizes, or
change:code for an open file over a change of theme (change.py).
Everything (HOME, XDG, repositories, fake Core) is private to this run; every
agent, repository, branch and commit below is invented sample data.
"""
import hashlib
import http.server
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path[:0] = [str(Path(__file__).parent), str(Path(__file__).parents[1])]
if len(sys.argv) < 4 or sys.argv[3] not in ("-", "typing", "undo", "asking", "change:code"):
    sys.exit(__doc__)
ROOT, OUT, VIEW = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
THEME = sys.argv[4] if len(sys.argv) > 4 else "dark"
W, H = (int(sys.argv[5]), int(sys.argv[6])) if len(sys.argv) > 6 else (1710, 1076)
TYPING, UNDO, ASKING, CHANGE = (VIEW == view for view in ("typing", "undo", "asking", "change:code"))
OUT.mkdir(parents=True, exist_ok=True)
for old in OUT.glob("*.png"):
    old.unlink()

from linux_smoke import (
    prepare_profile_env,
    send_json,
    start_unix_server,
    wait_for,
    write_library,
)
from change import over_a_change
from window import open_window, window_manager

# One clock for the runs of one draw.sh: change.py compares two of them.
NOW = int(os.environ.get("CLOCK", time.time()))

PANEL = 260
# What a window has beside its one pane.
BESIDE = 286
# The middle of the bar over an opened repository, in any window, and how far from the
# window's right side its last buttons are: the files column's, the menu's, the chat's.
BAR_Y = 75
FILES, MORE, CHAT = 136, 105, 50


def git(cwd, *args, stamp=None):
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(cwd),
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_AUTHOR_NAME": "Sample Developer",
        "GIT_AUTHOR_EMAIL": "sample@example.invalid",
        "GIT_COMMITTER_NAME": "Sample Developer",
        "GIT_COMMITTER_EMAIL": "sample@example.invalid",
    }
    if stamp is not None:
        date = f"{int(stamp)} +0000"
        env["GIT_AUTHOR_DATE"] = date
        env["GIT_COMMITTER_DATE"] = date
    subprocess.run(
        ["git", *args],
        cwd=str(cwd),
        env=env,
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )


def write_lines(path, count, prefix, stamp):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(f"{prefix} {i:05d}\n" for i in range(1, count + 1)))
    os.utime(path, (stamp, stamp))


def write_text(path, content, stamp):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content)
    os.utime(path, (stamp, stamp))


def write_bytes(path, data, stamp):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    os.utime(path, (stamp, stamp))


WINDOW_RS_BASE = """//! Sliding backpressure window for paired packet queues.

use std::collections::VecDeque;

/// Maximum frames held in flight before pausing the upstream reader.
pub const DEFAULT_LIMIT: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowState {
    Open,
    Paused,
}

#[derive(Debug)]
pub struct QueueWindow {
    limit: usize,
    pending: VecDeque<u64>,
}

impl QueueWindow {
    pub fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            pending: VecDeque::new(),
        }
    }

    /// How full the window is, in words for the log.
    pub fn describe(&self) -> &'static str {
        let free = self.limit.saturating_sub(self.pending.len());
        if self.pending.is_empty() {
            "idle"
        } else if free == 0 {
            "full"
        } else if free < self.limit / 4 {
            "nearly full"
        } else {
            "flowing"
        }
    }

    pub fn push(&mut self, seq: u64) -> FlowState {
        self.pending.push_back(seq);
        if self.pending.len() >= self.limit {
            FlowState::Paused
        } else {
            FlowState::Open
        }
    }
}
"""

WINDOW_RS_CHANGED = """//! Sliding backpressure window for paired packet queues.

use std::collections::VecDeque;

/// Maximum frames held in flight before pausing the upstream reader; once the ring reaches high-water, paired workers pause reads until an acknowledgement drains the queue below threshold and restores normal streaming throughput.
pub const DEFAULT_LIMIT: usize = 128;

/// High-water ratio at which the queue pauses upstream reads.
const HIGH_WATER_NUM: usize = 3;
const HIGH_WATER_DEN: usize = 4;

/// Where the window reports each pause.
const LOG_TARGET: &str = "router::queue::window";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowState {
    Open,
    Backpressure,
    Draining,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowMetrics {
    pub in_flight: usize,
    pub high_water: usize,
    pub dropped_frames: u64,
}

#[derive(Debug)]
pub struct QueueWindow {
    limit: usize,
    high_water: usize,
    dropped_frames: u64,
    pending: VecDeque<u64>,
}

impl QueueWindow {
    pub fn new(limit: usize) -> Self {
        let limit = limit.max(4);
        let high_water = ((limit * HIGH_WATER_NUM) / HIGH_WATER_DEN).max(1);
        Self {
            limit,
            high_water,
            dropped_frames: 0,
            pending: VecDeque::with_capacity(limit),
        }
    }

    /// How full the window is, in words for the log.
    pub fn describe(&self) -> &'static str {
        let free = self.limit.saturating_sub(self.pending.len());
        if self.pending.is_empty() {
            "idle"
        } else if free == 0 {
            "full"
        } else if free < self.limit / 4 {
            "nearly full"
        } else {
            "flowing"
        }
    }

    /// Queue a frame sequence number and report the resulting flow state.
    pub fn push(&mut self, seq: u64) -> FlowState {
        if self.pending.len() >= self.limit {
            self.dropped_frames = self.dropped_frames.saturating_add(1);
            return FlowState::Backpressure;
        }
        self.pending.push_back(seq);
        self.state()
    }

    /// Acknowledge all frames up to and including `ack_seq`.
    pub fn acknowledge(&mut self, ack_seq: u64) -> FlowState {
        while let Some(&front) = self.pending.front() {
            if front <= ack_seq {
                self.pending.pop_front();
            } else {
                break;
            }
        }
        self.state()
    }

    pub fn state(&self) -> FlowState {
        if self.pending.len() >= self.high_water {
            FlowState::Backpressure
        } else if self.pending.is_empty() {
            FlowState::Open
        } else {
            FlowState::Draining
        }
    }

    pub fn metrics(&self) -> WindowMetrics {
        WindowMetrics {
            in_flight: self.pending.len(),
            high_water: self.high_water,
            dropped_frames: self.dropped_frames,
        }
    }
}
"""

VOYAGE_FIRST = (
    "The ferry leaves the north quay at first light, and whoever wants to come along has to be "
    "there before the bell has rung for the second time. {word} The crossing takes most of the "
    "morning when the wind is from the west, and somewhat less when it is not; in the winter "
    "months the captain may decide to wait for the tide, which is then written on the board "
    "beside the ticket window, together with the hour at which the next boat is expected.\n\n"
)
VOYAGE_GONE = (
    "Until last year there was also a night boat, which carried the mail and up to twelve "
    "passengers, and which stopped at the lighthouse whenever a lamp was put in the lower "
    "window. It is no longer in service, and its timetable is kept here only for those who "
    "still have a ticket for it and would like to know where they can hand it in.\n\n"
)
VOYAGE_NEW = (
    "A second boat is planned for the summer. It will be smaller than the first one and will "
    "stop at both islands, so that nobody has to walk from one end of the long pier to the "
    "other with a trunk, a dog or a bicycle, as is the custom now on most of the busy days.\n\n"
)
VOYAGE_LIST = """- 🧭 ask for the way, 👩\u200d✈️ the pilot knows it, 👨\u200d👩\u200d👧\u200d👦 families board first, 🏳️\u200d🌈 flags are up all week, 🇯🇵 🇳🇴 🇨🇱 guests are welcome, ⚠️ mind the step, ✅ done
- → from here to there, ★ for the harbour master, … and so on, “quoted” words, naïve café, and a dash — like this one

"""
VOYAGE_REST = """清晨的渡船从北码头出发，想要同行的人必须在第二次钟声响起之前到达。如果风从西边吹来，航行需要大半个上午；冬天的时候，船长可能会决定等待潮水，那时开船的时间会写在售票窗旁边的木板上，旁边还写着下一班船预计到达的时间。

```rust
pub fn crossing(from: &Quay, to: &Quay, tide: Tide, wind: Wind) -> Result<Hours, Closed> { harbour().timetable().between(from, to).with(tide, wind).hours() }
```

"""
VOYAGE_LAST = (
    "Whoever has read this far may ring the bell once, softly, and then sit down on the bench "
    "by the water until somebody comes, which on a quiet day can take as long as it takes the "
    "gulls to notice that there is bread in one of the bags.\n\n"
    "The bell is old and has a crack in it, so please do not ring it again when nobody "
    "answers; the gulls will tell the others soon enough."
)
# One paragraph is changed, one only taken out and one only put in, with unchanged
# ones in between, and one is taken out at the very end.
VOYAGE_MD_BASE = (
    "# Voyage notes\n\n"
    + VOYAGE_FIRST.format(word="Nobody is let on board later.")
    + VOYAGE_LIST
    + VOYAGE_GONE
    + VOYAGE_REST
    + VOYAGE_LAST
    + "\n\n"
    + VOYAGE_GONE.strip()
    + "\n"
)
VOYAGE_MD_CHANGED = (
    "# Voyage notes\n\n"
    + VOYAGE_FIRST.format(word="Nobody but the baker is let on board later.")
    + VOYAGE_LIST
    + VOYAGE_REST
    + VOYAGE_NEW
    + VOYAGE_LAST
    + "\n"
)

COBALT_README = """# Cobalt ledger

A small **double-entry** ledger that keeps its journal in *append-only* files.

Every entry is written twice, once for the account it leaves and once for the account it reaches, and a snapshot is only taken when both sides add up to nothing, so a journal that was cut short by a crash is found the next time it is opened and never counted as balanced.

## Use

- Add entries with `Entry { account, delta }`.
- Check them with `is_balanced` before a snapshot.
- Read [the snapshot format](docs/snapshot.md) before you change it.
"""

RANKER_RS_BASE = """//! Incremental token ranker for local shard indexes.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Posting {
    pub doc_id: u32,
    pub offset: u32,
    pub weight: u16,
}

/// Rank postings by descending weight, breaking ties by document order.
pub fn rank_postings(postings: &mut [Posting]) {
    postings.sort_by(|a, b| {
        b.weight
            .cmp(&a.weight)
            .then_with(|| a.doc_id.cmp(&b.doc_id))
            .then_with(|| a.offset.cmp(&b.offset))
    });
}

/// Keep only the top `limit` ranked postings for the caller.
pub fn top_postings(mut postings: Vec<Posting>, limit: usize) -> Vec<Posting> {
    rank_postings(&mut postings);
    postings.truncate(limit);
    postings
}
"""


def init_repo(repo_dir, subject, stamp, files=None, texts=None):
    repo_dir.mkdir(parents=True, exist_ok=True)
    git(repo_dir, "init", "-q", "-b", "main", stamp=stamp)
    readme = repo_dir / "README.md"
    readme.write_text(f"# {repo_dir.name}\n")
    os.utime(readme, (stamp, stamp))
    for rel, count, prefix in files or []:
        write_lines(repo_dir / rel, count, prefix, stamp)
    for rel, content in texts or []:
        write_text(repo_dir / rel, content, stamp)
    git(repo_dir, "add", "-A", stamp=stamp)
    git(repo_dir, "commit", "-qm", subject, stamp=stamp)


def build_fixtures(repos_root):
    """Create invented private Git repositories spanning several days."""
    # 1. Two long changed worktrees with large counts, two agents (one working),
    #    plus realistic Rust files, duplicate basenames, deleted/renamed/binary
    #    files, and four worktrees for the opened-repository views. A fifth, the
    #    newest, is a swarm's: listed there, but no tag and no agent of its own.
    harbor = repos_root / "harbor-router"
    base_ts = NOW - 6 * 3600
    init_repo(
        harbor,
        "Initialize packet router skeleton",
        base_ts,
        files=[
            ("src/router.rs", 3210, "// router line"),
            ("src/handshake.rs", 1140, "// handshake line"),
        ],
        texts=[
            ("Cargo.toml", '[workspace]\nmembers = ["crates/router"]\n'),
            ("docs/protocol.md", "# Harbor Packet Protocol\n\nFrame layout notes.\n"),
            ("crates/router/Cargo.toml", '[package]\nname = "harbor-router"\nversion = "0.1.0"\n'),
            ("crates/router/src/lib.rs", "pub mod channel;\npub mod codec;\npub mod queue;\n"),
            ("crates/router/src/queue/mod.rs", "pub mod frame;\npub mod window;\n"),
            ("crates/router/src/queue/window.rs", WINDOW_RS_BASE),
            ("crates/router/src/queue/frame.rs", "pub struct QueuedFrame { pub seq: u64 }\n"),
            ("crates/router/src/queue/tests.rs", "// Queue unit tests.\n"),
            ("crates/router/src/codec/mod.rs", "pub mod frame;\n"),
            # Not the last one of the changed files, so that the row to the next
            # one stands below its text.
            ("src/passage.md", VOYAGE_MD_BASE),
            ("crates/router/src/codec/frame.rs", "pub struct WireFrame { pub tag: u8 }\n"),
            (
                "crates/router/src/session.rs",
                "pub struct Session { pub id: u64, pub active: bool }\n"
                "impl Session {\n"
                "    pub fn open(id: u64) -> Self { Self { id, active: true } }\n"
                "    pub fn close(&mut self) { self.active = false; }\n"
                "}\n",
            ),
            (
                "crates/router/src/legacy_poll.rs",
                "// Legacy polling loop removed in favor of backpressure windows.\n"
                "pub fn poll_once() -> bool { false }\n",
            ),
        ],
    )
    wt_stream = repos_root / "harbor-router-stream"
    ts_stream = NOW - 3600
    git(
        harbor,
        "worktree",
        "add",
        "-q",
        "-b",
        "feature/streaming-backpressure-queue-window",
        str(wt_stream),
        "main",
        stamp=ts_stream,
    )
    write_lines(wt_stream / "src/router.rs", 0, "", ts_stream)
    write_lines(wt_stream / "src/backpressure.rs", 19420, "// frame", ts_stream)
    write_text(wt_stream / "crates/router/src/queue/window.rs", WINDOW_RS_CHANGED, ts_stream)
    write_text(wt_stream / "src/passage.md", VOYAGE_MD_CHANGED, ts_stream)
    write_text(
        wt_stream / "crates/router/src/queue/frame.rs",
        "pub struct QueuedFrame {\n    pub seq: u64,\n    pub bytes: usize,\n}\n",
        ts_stream,
    )
    write_text(
        wt_stream / "crates/router/src/codec/frame.rs",
        "pub struct WireFrame {\n    pub tag: u8,\n    pub flags: u8,\n    pub len: u32,\n}\n",
        ts_stream,
    )
    (wt_stream / "crates/router/src/legacy_poll.rs").unlink()
    git(
        wt_stream,
        "mv",
        "crates/router/src/session.rs",
        "crates/router/src/channel.rs",
        stamp=ts_stream,
    )
    write_text(
        wt_stream / "crates/router/src/counters.rs",
        "#[derive(Default)]\npub struct Counters {\n    pub frames_in: u64,\n    pub frames_out: u64,\n}\n",
        ts_stream,
    )
    write_bytes(
        wt_stream / "crates/router/assets/binary.dat",
        b"\x89PKT\x00\x01\x02\x03\x00harbor-sample-frame",
        ts_stream,
    )
    git(wt_stream, "add", "-A", stamp=ts_stream)
    git(
        wt_stream,
        "commit",
        "-qm",
        "Route backpressure frames across paired workers",
        stamp=ts_stream,
    )
    # The renamed file too has the time of its checkout until it is given one.
    for changed in ("src/backpressure.rs", "crates/router/src/channel.rs"):
        os.utime(wt_stream / changed, (ts_stream, ts_stream))

    wt_handshake = repos_root / "harbor-router-handshake"
    ts_handshake = NOW - 2 * 3600
    git(
        harbor,
        "worktree",
        "add",
        "-q",
        "-b",
        "fix/reconnect-handshake-timeout-budget",
        str(wt_handshake),
        "main",
        stamp=ts_handshake,
    )
    write_lines(wt_handshake / "src/handshake.rs", 0, "", ts_handshake)
    write_lines(wt_handshake / "src/timeout_budget.rs", 12180, "// budget", ts_handshake)
    git(wt_handshake, "add", "-A", stamp=ts_handshake)
    git(
        wt_handshake,
        "commit",
        "-qm",
        "Budget reconnect handshakes per peer",
        stamp=ts_handshake,
    )
    os.utime(wt_handshake / "src/timeout_budget.rs", (ts_handshake, ts_handshake))

    wt_baseline = repos_root / "harbor-router-baseline"
    ts_baseline = NOW - 5 * 3600
    git(
        harbor,
        "worktree",
        "add",
        "-q",
        "-b",
        "release/v2-baseline",
        str(wt_baseline),
        "main",
        stamp=ts_baseline,
    )

    wt_limits = repos_root / "harbor-router-frame-limits"
    ts_limits = NOW - 1200
    git(
        harbor,
        "worktree",
        "add",
        "-q",
        "-b",
        "swarm/frame-limits",
        str(wt_limits),
        "main",
        stamp=ts_limits,
    )
    write_lines(wt_limits / "src/frame_limits.rs", 260, "// limit", ts_limits)

    # 2. Today: one changed worktree tag, 16 worktrees total (for many-worktrees view).
    lantern = repos_root / "lantern-index"
    init_repo(
        lantern,
        "Prepare shard reader",
        NOW - 19 * 3600,
        texts=[("src/ranker.rs", RANKER_RS_BASE)],
    )
    wt_ranker = repos_root / "lantern-index-ranker"
    ts_ranker = NOW - 3 * 3600
    git(
        lantern,
        "worktree",
        "add",
        "-q",
        "-b",
        "topic/incremental-ranker",
        str(wt_ranker),
        "main",
        stamp=ts_ranker,
    )
    write_text(
        wt_ranker / "src/ranker.rs",
        RANKER_RS_BASE
        + "\n/// Merge two sorted posting slices without allocating twice.\n"
        "pub fn merge_postings(a: &[Posting], b: &[Posting]) -> Vec<Posting> {\n"
        "    let mut merged = Vec::with_capacity(a.len() + b.len());\n"
        "    merged.extend_from_slice(a);\n"
        "    merged.extend_from_slice(b);\n"
        "    rank_postings(&mut merged);\n"
        "    merged\n"
        "}\n",
        ts_ranker,
    )
    write_lines(wt_ranker / "src/incremental.rs", 340, "// token offset", ts_ranker)
    git(wt_ranker, "add", "-A", stamp=ts_ranker)
    git(
        wt_ranker,
        "commit",
        "-qm",
        "Index incremental token offsets for fast lookup",
        stamp=ts_ranker,
    )
    os.utime(wt_ranker / "src/incremental.rs", (ts_ranker, ts_ranker))

    # 14 additional clean worktrees (total 16 with main + topic/incremental-ranker)
    # ordered deterministically by decreasing committer_time so shard-08 sits at #8.
    for idx in range(2, 16):
        wt_shard = repos_root / f"lantern-index-shard-{idx:02d}"
        ts_shard = NOW - (3 + idx) * 3600
        git(
            lantern,
            "worktree",
            "add",
            "-q",
            "-b",
            f"shard-{idx:02d}",
            str(wt_shard),
            "main",
            stamp=ts_shard,
        )
        git(
            wt_shard,
            "commit",
            "--allow-empty",
            "-qm",
            f"Checkpoint shard {idx:02d} baseline",
            stamp=ts_shard,
        )

    # 3. Yesterday: clean repository (single worktree, realistic files).
    cobalt = repos_root / "cobalt-ledger"
    init_repo(
        cobalt,
        "Verify balanced journal entries before snapshot",
        NOW - 26 * 3600,
        texts=[
            ("README.md", COBALT_README),
            ("Cargo.toml", '[package]\nname = "cobalt-ledger"\nversion = "0.2.0"\n'),
            ("src/ledger.rs", "pub struct Entry { pub account: u32, pub delta: i64 }\n"),
            ("src/snapshot.rs", "pub fn checksum(entries: &[super::ledger::Entry]) -> i64 {\n    entries.iter().map(|e| e.delta).sum()\n}\n"),
            ("src/balance.rs", "pub fn is_balanced(sum: i64) -> bool { sum == 0 }\n"),
        ],
    )

    # 4. Last week: clean repository.
    quartz = repos_root / "quartz-parser"
    init_repo(
        quartz,
        "Stream nested grammar tokens without copying",
        NOW - 4 * 86400,
    )

    # 5. Earlier month: a worktree whose branch has a name of 100 letters.
    terracotta = repos_root / "terracotta-cli"
    init_repo(
        terracotta,
        "Format table output with fixed column widths",
        NOW - 35 * 86400,
    )
    wt_columns = repos_root / "terracotta-cli-columns"
    ts_columns = NOW - 34 * 86400
    git(
        terracotta,
        "worktree",
        "add",
        "-q",
        "-b",
        "feature/keep-the-columns-of-every-table-aligned-when-a-cell-holds-wide-letters"
        "-or-a-line-break-in-it",
        str(wt_columns),
        "main",
        stamp=ts_columns,
    )
    write_lines(wt_columns / "src/columns.rs", 48, "// column", ts_columns)
    git(wt_columns, "add", "-A", stamp=ts_columns)
    git(wt_columns, "commit", "-qm", "Measure wide letters by their cells", stamp=ts_columns)
    os.utime(wt_columns / "src/columns.rs", (ts_columns, ts_columns))

    # 6. Unreadable repository (discovered by place::find, fails git read).
    meadow = repos_root / "meadow-bridge"
    init_repo(meadow, "Draft bridge transport", NOW - 12 * 86400)
    (meadow / ".git/config").write_text("[broken\n")

    return {
        "sparrow": ("codex", "busy", 180, wt_stream),
        "kestrel": ("claude", "idle", 900, wt_handshake),
        "marlin": ("antigravity", "idle", 1400, wt_ranker),
        "osprey": ("codex", "idle", 3600, cobalt),
        "finch": ("claude", "idle", 7200, quartz),
        "wren": ("antigravity", "idle", 9000, terracotta),
        "plover": ("codex", "idle", 5400, meadow),
        "frame-limits-coder": ("claude", "busy", 240, wt_limits, "frame-limits", "kestrel"),
    }


# Who else can be asked about the first worktree. One name is wider than a slim chat.
OTHERS = ["frame-limits-and-acknowledgements-in-the-router-coder", "osprey", "kestrel", "finch"]
OTHERS += ["frame-limits-coder", "wire-reviewer", "docs", "release-notes", "heron"]


def said(id, minutes, text, agent=None, anchor=None, changed=()):
    """A message about code, so many minutes old: the agent's, with the files it says it
    changed, or the person's."""
    at = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - 60 * minutes))
    author = dict(type="agent", agent_id="r-" + agent, name=agent) if agent else dict(type="owner")
    delivery = None if agent else "delivered"
    return dict(
        id=id,
        kind="message",
        created_at=at,
        author=author,
        text=text,
        anchor=anchor,
        delivery=delivery,
        changed_files=list(changed),
    )


def asking(ui, mode, repos_root):
    """The chat about the code: beside it and over it, what its next message is about,
    and each case in which nothing can be sent. Returns what could not be taken."""
    missed = []
    # The line numbers beside the files column, a line's height, and where words are
    # looked for: in the code beside an open chat, in the column and at its foot.
    numbers, row = PANEL + 290, 20
    code = dict(min_x=numbers + 30, max_x=PANEL + 930, min_y=BAR_Y + 30)
    files = dict(min_x=PANEL, max_x=PANEL + 280, min_y=80, max_y=720)
    worktrees = dict(min_x=PANEL, max_x=PANEL + 280, min_y=680, max_y=872)

    def press(words, shot_name, **part):
        """Click the first of `words` that is read there: a long name is cut."""
        found = any(ui.click(word, tries=5, **part) for word in words)
        if not found:
            missed.append(f"{shot_name}: could not find {' or '.join(words)}")
        ui.still()
        return found

    def write(text):
        ui.command("xdotool", "type", "--clearmodifiers", "--delay", "20", text)
        ui.still()

    def ask_about(word, text, shot_name, lines=1):
        """Select lines by their numbers, down from the one with `word`, and ask by the
        key. Else the text would go into the file."""
        found = ui.wait(word, **code)
        if not found:
            missed.append(f"{shot_name}: could not find {word}")
            return False
        y = ui.middle(found)[1]
        ui.command("xdotool", "mousemove", "--window", ui.id, str(numbers), str(y))
        ui.command("xdotool", "mousedown", "1")
        for line in range(1, lines):
            ui.command("xdotool", "mousemove", "--window", ui.id, str(numbers), str(y + line * row))
            time.sleep(0.2)
        ui.command("xdotool", "mouseup", "1")
        ui.key("ctrl+l")
        write(text)
        return True

    def ask_in(names, text, shot_name, file=None):
        """Go to another worktree, by a part of its name, and ask there by the pill."""
        if press(names, shot_name, **worktrees):
            if file:
                press((file,), shot_name, **files)
            ui.click_at(ui.size[0] - CHAT, BAR_Y)
            write(text)
            ui.shot(shot_name)

    ui.resize(1400 + BESIDE, 900)
    ui.still()
    if not press(("harbor-router",), "20-chat", min_x=PANEL + 260, min_y=80):
        return missed
    press(("window.rs",), "20-chat", **files)

    # 20: Lines that were put in, asked about in panes of four widths.
    if ask_about("ratio", "Is three quarters also right for a window of four frames?", "20-chat", lines=3):
        for pane in (1400, 900, 700, 480):
            ui.resize(pane + BESIDE, 900)
            ui.still()
            ui.shot(f"20-chat-{pane}")
        ui.resize(1400 + BESIDE, 900)
        ui.still()
        ui.key("Return")

    # 21: A line that was taken out. The question before it is sent.
    if ask_about("Paused", "Did anything still wait for this one?", "21-chat-old-line"):
        ui.shot("21-chat-old-line")
        ui.key("Return")

    # 22: Lines of a text that is not saved, and the same after Save.
    if press(("ratio",), "22-chat-unsaved", **code):
        ui.key("End")
        write(" Counted in frames.")
        if ask_about("ratio", "Should these two be one fraction?", "22-chat-unsaved", lines=3):
            ui.shot("22-chat-unsaved")
            if press(("Save",), "22b-chat-saved", min_x=PANEL + 950, min_y=450):
                ui.shot("22b-chat-saved")

    # 27: One more agent that can be asked, then nine, and one of a long name chosen, in
    #     panes with a wide and a slim chat. Put away and opened, it is read anew.
    def chat_in(pane):
        """A pane so wide, and where its chat is and says who it is with."""
        ui.resize(pane + BESIDE, 900)
        ui.still()
        chat = dict(min_x=pane + PANEL - (474 if pane == 1400 else 358))
        return dict(chat, min_y=500), dict(chat, min_y=BAR_Y + 20, max_y=BAR_Y + 85)

    long = (OTHERS[0][:16],)
    for others in (1, len(OTHERS)):
        mode["others"] = OTHERS[:others]
        for _ in range(2):
            ui.click_at(ui.size[0] - CHAT, BAR_Y)
        for pane in (1400, 700):
            name = f"27-chat-{others + 1}-agents-{pane}"
            _, header = chat_in(pane)
            ui.shot(name)
            if press(("sparrow",), name, **header):
                ui.shot(f"{name}-open")
                press(("sparrow",), name, **header)
    name = "27b-chat-long-name"
    choices, header = chat_in(700)
    if press(("sparrow",), name, **header) and press(long, name, **choices):
        ui.shot(f"{name}-700")
        choices, header = chat_in(1400)
        ui.shot(f"{name}-1400")
        # The chat is seen once more below, with the one who was asked before.
        if press(long, name, **header):
            press(("sparrow",), name, **choices, last=True)
    mode["others"] = []

    # 23 to 25: A joined machine whose home is too old, a Core that does not answer,
    #     and a worktree in which nobody works.
    mode["chats"] = "old"
    ask_in(("reconnect", "fix/recon"), "Is this budget for each peer?", "23-chat-core-too-old")
    mode["chats"] = "away"
    ask_in(("swarm/fra", "frame-limits"), "Where does this limit come from?", "24-chat-core-away")
    mode["chats"] = "kept"
    ask_in(("v2-baseline", "release/v2"), "Which crates ship with it?", "25-chat-nobody", file="Cargo.toml")

    # 26: The first worktree again, whose folder goes while its chat is open.
    if press(("feature/s", "streaming"), "26-chat-folder-gone", **worktrees):
        stream = repos_root / "harbor-router-stream"
        git(repos_root / "harbor-router", "worktree", "remove", "--force", str(stream))
        if not ui.wait("longer", tries=90, **code):
            missed.append("26-chat-folder-gone: the app did not say that it is gone")
        ui.still()
        ui.shot("26-chat-folder-gone")
    return missed


with tempfile.TemporaryDirectory(prefix="ai-code-") as d:
    root = Path(d)
    env, served, socket_path = prepare_profile_env(
        root, settings_prefix=f'theme = "{THEME}"\n'
    )
    agents_by_name = build_fixtures(root / "repos")
    # `chats`: Core keeps those about code, is too old for them, or does not answer.
    # `others`: who can be asked besides the one that works in a worktree.
    mode = {"agents": "full", "chats": "kept", "others": []}
    polls = {"n": 0}
    requests = []
    chats = {}

    def chat_about(folder):
        """The chat about the worktree at `folder`, with the agent that works there."""
        folders = {str(agent[3].resolve()): name for name, agent in agents_by_name.items()}
        chat = dict(id=hashlib.md5(folder.encode()).hexdigest(), agent=folders.get(folder), entries=[])
        if chat["agent"] == "sparrow":
            place = dict(path="crates/router/src/queue/window.rs", first_line=6, last_line=6, side="current")
            queue = "crates/router/src/queue/"
            # Two of one name, one whose name is wider than the chat, and one too many.
            many = [queue + name for name in ("window.rs", "ack.rs", "credit.rs", "limits.rs", "paired.rs")]
            many += ["crates/router/src/lib.rs", "crates/wire/src/lib.rs", "crates/wire/src/frame.rs"]
            many += ["crates/router/tests/two_paired_workers_that_share_one_window_do_not_stand_still_after_a_burst.rs"]
            many += ["crates/router/Cargo.toml", "docs/flow-control.md", "docs/limits.md", "CHANGELOG.md"]
            chat["entries"] = [
                said(1, 34, "Can the two workers share one window?"),
                said(2, 21, "They do now.", agent="sparrow", changed=many),
                said(3, 14, "Why is the limit 128 now?", anchor=dict(label="window.rs, line 6", code=place)),
                said(4, 12, "Two paired workers share one window. With 64 frames **one burst filled it**, and both "
                     "stood still until the next acknowledgement.", agent="sparrow",
                     changed=[queue + "window.rs", queue + "limits.rs"]),
            ]
        return chats.setdefault(chat["id"], chat)

    def chat_at(path):
        """The chat that a request is about, and what it asks for besides the messages."""
        id, _, act = path.partition("/api/conversations/code/")[2].partition("/")
        return chats.get(id), act

    def chat_page(chat):
        agent, entries = chat["agent"], chat["entries"]
        responsible = dict(agent_id=agent and "r-" + agent, name=agent, status="active" if agent else "unassigned")
        others = [dict(agent_id="r-" + name, name=name, status="active", responsible=False) for name in mode["others"]]
        return dict(
            kind="code",
            artifact_id=chat["id"],
            responsible=responsible,
            participants=[dict(responsible, responsible=True), *others] if agent else [],
            total=len(entries),
            unread=0,
            read_through=entries[-1]["id"] if entries else None,
            entries=entries,
            older=None,
            newer=None,
        )

    def agent_item(name, runtime, state, since, folder, swarm=None, superior=None):
        if CHANGE and state == "busy":
            state = "idle"  # The arc of one at work turns, so no two pictures are the same.
        return dict(
            name=name,
            registration_id="r-" + name,
            runtime=runtime,
            model=None,
            role="swarm_member" if swarm else "main",
            superior=superior,
            tags=[f"swarm:{swarm}"] if swarm else [],
            state=state,
            online=True,
            state_since=NOW - since,
            dir=str(folder),
            machine=dict(id=served["machine"]["id"], name="linux-build-1"),
        )

    class Provider(http.server.BaseHTTPRequestHandler):
        def is_away(self, path):
            """Whether this is about code while Core does not answer that."""
            is_about_code = path.startswith(("/api/code/", "/api/conversations/code/"))
            return mode["chats"] == "away" and is_about_code

        def sent(self):
            return json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)) or b"{}")

        def do_GET(self):
            requests.append(self.path)
            path = self.path.split("?", 1)[0]
            if self.is_away(path):
                return
            status = 200
            body = dict(items=[], has_more=False, next_cursor=None, next_before_id=None)
            if path == "/health":
                body = dict(status="ok", version="0.5.9")
            elif path == "/api/profile":
                body = served
            elif path == "/api/agents":
                polls["n"] += 1
                which = mode["agents"]
                if which == "full":
                    names = list(agents_by_name.keys())
                elif which == "clean":
                    names = ["osprey", "finch"]
                else:
                    names = []
                body = dict(
                    items=[
                        agent_item(name, *agents_by_name[name]) for name in names
                    ]
                )
            elif path == "/api/swarms":
                crew = ["frame-limits-coder"]
                body = dict(
                    items=[
                        dict(
                            name="frame-limits",
                            status="developing",
                            initiator="kestrel",
                            coordinator=crew[0],
                            members=[dict(name=name) for name in crew],
                        )
                    ]
                )
            elif chat_at(path)[0]:
                body = chat_page(chat_at(path)[0])
            elif path == "/api/code/worktrees" and mode["chats"] == "old":
                status, body = 404, {}
            elif path.startswith("/api/conversations") or path == "/api/stream":
                status, body = 404, {}
            send_json(self, status, body)

        def do_PUT(self):
            requests.append("PUT " + self.path)
            told = self.sent()
            if self.is_away(self.path):
                return
            if self.path == "/api/code/worktrees":
                send_json(self, 200, dict(worktree_id=chat_about(told["path"])["id"]))
            else:
                send_json(self, 404, {})

        def do_POST(self):
            requests.append("POST " + self.path)
            sent = self.sent()
            if self.is_away(self.path):
                return
            chat, act = chat_at(self.path)
            if chat and act == "messages":
                entry = said(len(chat["entries"]) + 1, 0, sent["text"], anchor=sent.get("anchor"))
                chat["entries"].append(entry)
                send_json(self, 201, dict(result="accepted", entry=entry))
            elif chat and act == "read":
                total = len(chat["entries"])
                send_json(self, 200, dict(read_through=sent["read_through"], unread=0, total=total))
            else:
                send_json(self, 404, {})

        def log_message(self, *_):
            pass

    server = start_unix_server(socket_path, Provider)

    code_tab = dict(
        id="000000000002",
        name="Code",
        focus="000000000003",
        tree=dict(id="000000000003", agent=None, view="reports", view_feed="code"),
    )
    second_tab = dict(
        id="000000000004",
        name="Second",
        focus="000000000005",
        tree=dict(id="000000000005", agent=None, view="reports", view_feed="code"),
    )
    model = dict(
        version=2,
        focus=False,
        selected="000000000001",
        workspaces=[
            dict(
                id="000000000001",
                name="Sample space",
                profile_id=served["profile_id"],
                selected="000000000002",
                tabs=[code_tab] + ([second_tab] if TYPING else []),
            )
        ],
    )
    library = write_library(root, model)

    try:
        if ASKING:
            with window_manager(env, OUT), open_window(
                ROOT, env, library, OUT, (1400 + BESIDE, 900)
            ) as ui:
                wait_for(lambda: polls["n"] >= 1, "initial agents poll", 60)
                time.sleep(5)
                missed = asking(ui, mode, root / "repos")
            sys.exit("missed shots: " + "; ".join(missed) if missed else 0)
        with window_manager(env, OUT), open_window(
            ROOT, env, library, OUT, (W, H)
        ) as ui:
            missed = []

            def require_click(word, shot_name, **kwargs):
                found = ui.click(word, **kwargs)
                if not found:
                    msg = f"{shot_name}: could not find {word!r}"
                    print("MISSING SHOT:", msg)
                    missed.append(msg)
                return found

            def scroll_horiz(x, y, *, left=False, times=30):
                ui.command("xdotool", "mousemove", "--window", ui.id, str(x), str(y))
                ui.command(
                    "xdotool",
                    "click",
                    "--repeat",
                    str(times),
                    "--delay",
                    "40",
                    "6" if left else "7",
                )
                time.sleep(1.5)

            def open_file(shot_name):
                if not require_click(
                    "harbor-router", shot_name, tries=10, min_x=PANEL + 260, min_y=80
                ):
                    return False
                time.sleep(2.5)
                ui.still()
                column = dict(min_x=PANEL, max_x=PANEL + 280, min_y=80, max_y=H - 180)
                found = require_click("window.rs", shot_name, tries=10, **column)
                ui.still()
                return found

            def undo_shots():
                """The button over a change: at the end of a line that goes on past
                the pane, on a line that wraps, under the pointer, and after a click."""
                part = dict(min_x=PANEL + 280, min_y=100)

                def over(name, word, button_too=False):
                    """The pointer on a line of a change, then on its button."""
                    if not ui.hover(word, tries=10, **part):
                        missed.append(f"{name}: could not find {word!r}")
                        return
                    ui.shot(name, rest=False)
                    if not (button := ui.wait("Undo", tries=8, **part)):
                        missed.append(f"{name}: no button")
                    elif button_too:
                        ui.hover_at(*ui.middle(button))
                        ui.shot(f"{name}-pointed", rest=False)

                if not open_file("30-code-undo"):
                    return
                over("30-code-undo", "ratio", button_too=True)
                ui.click("Undo", tries=8, **part)
                ui.still()
                ui.shot("31-code-undone")
                ui.key("ctrl+z")
                ui.resize(980, 820)
                ui.still()
                part["min_x"] = PANEL
                over("30-code-undo-slim", "ratio")
                ui.resize(W, H)
                ui.still()
                part["min_x"] = PANEL + 280
                column = dict(min_x=PANEL, max_x=PANEL + 280, min_y=80, max_y=H - 180)
                if require_click("passage.md", "32-code-undo-wrapped", tries=10, **column):
                    ui.still()
                    over("32-code-undo-wrapped", "baker", button_too=True)
                    ui.resize(980, 820)
                    ui.still()
                    part["min_x"] = PANEL
                    over("32-code-undo-wrapped-slim", "baker")

            def typing_shots():
                """A file with a caret, each thing the line below it can say, and
                the list of what is not saved; wide and in a narrow window."""
                file = root / "repos/harbor-router-stream/crates/router/src/queue/window.rs"
                original = file.read_text()
                text = (PANEL + 800, 300)

                def write(words):
                    ui.click_at(*text)
                    ui.command("xdotool", "type", "--delay", "40", words)
                    ui.still()

                def shots(name, word=None, min_y=H // 2):
                    if word and not ui.wait(word, tries=40, min_x=PANEL, min_y=min_y):
                        missed.append(f"{name}: could not find {word!r}")
                    ui.still()
                    ui.shot(name)
                    ui.resize(980, 820)
                    ui.still()
                    ui.shot(f"{name}-slim")
                    ui.resize(W, H)
                    ui.still()

                # The window gets no narrower than this, so the panel is drawn wider.
                EDGE = 270

                def drag_panel(start, end):
                    ui.command("xdotool", "mousemove", "--window", ui.id, str(start), "400", "mousedown", "1")
                    for x in ((start + end) // 2, end):
                        ui.command("xdotool", "mousemove", "--window", ui.id, str(x), "400")
                        time.sleep(0.5)
                    ui.command("xdotool", "mouseup", "1")
                    ui.still()

                def slim(name):
                    ui.resize(640, 820)
                    ui.still()
                    ui.shot(f"{name}-slimmer")
                    drag_panel(EDGE, EDGE + 70)
                    ui.shot(f"{name}-slimmest")
                    drag_panel(EDGE + 70, EDGE)
                    ui.resize(W, H)
                    ui.still()

                if not open_file("20-code-typed"):
                    return
                write("let answer = 42; ")
                shots("20-code-typed")

                # The same file in another tab, which can take the text over.
                if ui.click("Second", max_x=PANEL) and open_file("21-code-in-another-pane"):
                    shots("21-code-in-another-pane", "Bring")
                ui.click("Code", max_x=PANEL)
                ui.still()

                file.write_text(original + "\n// Written by an agent meanwhile.\n")
                shots("22-code-changed-on-disk", "Keep")
                if require_click("Use", "23-code-kept", tries=8, min_x=PANEL, min_y=H // 2):
                    shots("23-code-kept", "until")

                write("let second = 7; ")
                file.unlink()
                shots("24-code-gone", "Discard")
                slim("24-code-gone")
                # With its folder gone too it cannot be made anew.
                away = file.parent.with_name("away")
                file.parent.rename(away)
                if require_click("Save", "24-code-not-saved-again", tries=8, min_x=PANEL, min_y=H // 2):
                    shots("24-code-not-saved-again", "could")
                    slim("24-code-not-saved-again")
                away.rename(file.parent)
                file.write_text(original)
                time.sleep(4)
                # The text that is back is another one, so this is asked first.
                if not require_click("Keep", "25-code-not-saved", tries=8, min_x=PANEL, min_y=H // 2):
                    return
                ui.still()

                # A folder that takes no new file: saving fails.
                write("let third = 9; ")
                file.chmod(0o444)
                file.parent.chmod(0o555)
                ui.key("ctrl+s")
                shots("25-code-not-saved", "again")
                file.parent.chmod(0o755)
                file.chmod(0o644)

                # A program that has the file open writes on into it after a save has
                # replaced it. The read after the next save looks for that.
                with file.open("a") as held:
                    ui.key("ctrl+s")
                    ui.still()
                    time.sleep(3)
                    held.write("// Written on by a program that had this open.\n")
                    held.flush()
                    write("let fourth = 3; ")
                    ui.key("ctrl+s")
                    shots("26-code-written-late", "Another")
                write("let fifth = 1; ")

                # The first Escape puts the caret away, the second leaves the file.
                ui.key("Escape")
                ui.key("Escape")
                ui.still()
                column = dict(min_x=PANEL, max_x=PANEL + 260, min_y=60)
                if not require_click("saved", "27-code-not-saved-list", tries=8, **column):
                    return
                shots("27-code-not-saved-list")

                # In slim panes, and once a kept text could not be read.
                slim("27-code-not-saved-list")
                for kept in root.rglob("code-drafts/*.kept"):
                    kept.chmod(0)
                if require_click("Copy", "28-code-not-copied", tries=8, min_x=PANEL):
                    shots("28-code-not-copied", "could", min_y=0)
                    slim("28-code-not-copied")

            if TYPING or UNDO or CHANGE:
                wait_for(lambda: polls["n"] >= 1, "initial agents poll", 60)
                time.sleep(5)
                ui.still()
                if CHANGE:
                    opened = open_file("change:code")
                    sys.exit(over_a_change(ui, root, THEME) if opened else "; ".join(missed))
                typing_shots() if TYPING else undo_shots()
                if missed:
                    raise RuntimeError("missed shots: " + "; ".join(missed))
                print("done")
                sys.exit()

            # 01: Full list at wide size (several days, two long tags with large
            # counts, one tag, clean repos, unreadable repo, two agents, one working).
            wait_for(lambda: polls["n"] >= 1, "initial agents poll", 60)
            time.sleep(5)
            ui.still()
            ui.shot("01-code-list")

            # 02: One agent chosen from the Agents column.
            if require_click(
                "sparrow",
                "02-code-agent-chosen",
                tries=8,
                min_x=PANEL,
                max_x=PANEL + 260,
                min_y=160,
            ):
                time.sleep(2)
                ui.shot("02-code-agent-chosen")
                ui.click(
                    "repositories",
                    tries=6,
                    min_x=PANEL,
                    max_x=PANEL + 260,
                    min_y=60,
                    max_y=260,
                )

            # 03: Nothing found via search.
            if not ui.click(
                "repository",
                tries=6,
                min_x=PANEL,
                max_x=PANEL + 260,
                min_y=40,
                max_y=180,
            ):
                ui.key("slash")
            ui.command(
                "xdotool", "type", "--clearmodifiers", "--delay", "40", "zzznomatch"
            )
            time.sleep(2)
            ui.shot("03-code-nothing-found")
            ui.key("ctrl+a")
            ui.key("BackSpace")
            ui.key("Escape")
            time.sleep(1.5)

            # 04: Code in a pane ~1100 px wide (two tags, shrinking names).
            ui.resize(1396, 900)
            ui.still()
            ui.shot("04-code-1100")

            # 05: Code in a pane ~900 px wide (left column + one tag, cut name).
            ui.resize(1196, 900)
            ui.still()
            ui.shot("05-code-900")

            # 06: Slim pane (< 900 px) with choices menu open.
            ui.resize(980, 820)
            ui.still()
            if require_click(
                "repositories",
                "06-code-slim-choices",
                tries=8,
                min_x=PANEL,
                max_y=140,
            ):
                time.sleep(1.5)
                ui.shot("06-code-slim-choices")
                ui.key("Escape")

            def turn_files(shot_name):
                """Picture the open file with the files column put away or, in a
                narrow pane, laid over it, by its button in the bar. No word is
                on it."""
                button = (ui.size[0] - FILES, BAR_Y)
                ui.click_at(*button)
                ui.still()
                ui.shot(shot_name)
                ui.click_at(*button)
                ui.still()

            def name_menu(shot_name, x):
                """Picture the menu of the name in the bar that is at `x` while
                the files column is away: the worktree's or the open file's."""
                ui.click_at(x, BAR_Y)
                ui.still()
                ui.shot(shot_name)
                ui.key("Escape")
                ui.still()

            def wrap_lines(menu_shot, shot_name):
                """Picture the menu at the end of the bar, and the open file with
                its lines wrapped by it, or no longer."""
                button = (ui.size[0] - MORE, BAR_Y)
                for shot in (shot_name, None):
                    ui.click_at(*button)
                    ui.still()
                    if shot:
                        ui.shot(menu_shot)
                    if not require_click("Wrap", menu_shot, tries=8, min_x=PANEL):
                        return
                    ui.still()
                    if shot:
                        ui.shot(shot)

            # Back to wide for opened-repository shots (S4) before mutating agents.
            ui.resize(W, H)
            ui.still()

            # 09: Changed open (realistic Rust file with a wide line for sideways
            #     scrolling, duplicate basenames with muted folders,
            #     deleted/renamed/binary files, Worktrees at foot). The swarm's
            #     worktree is newer, but the row does not open it by itself.
            if require_click(
                "harbor-router",
                "09-code-open-changed",
                tries=10,
                min_x=PANEL + 260,
                min_y=80,
            ):
                time.sleep(2.5)
                ui.still()
                if require_click(
                    "window.rs",
                    "09-code-open-changed",
                    tries=10,
                    min_x=PANEL,
                    max_x=PANEL + 280,
                    min_y=80,
                    max_y=H - 180,
                ):
                    ui.still()
                    ui.shot("09-code-open-changed")
                    turn_files("09f-code-files-away")
                    # 09i, 09j: The worktrees and the changed files from the
                    #     bar, with the column away. 09k, 09l: The worktrees in
                    #     panes of 1200 and 420 px, whose names begin alike.
                    ui.click_at(ui.size[0] - FILES, BAR_Y)
                    ui.still()
                    name_menu("09i-code-worktrees-menu", PANEL + 260)
                    name_menu("09j-code-changed-files-menu", PANEL + 510)
                    ui.resize(1200 + BESIDE, 900)
                    ui.still()
                    name_menu("09k-code-worktrees-menu-1200", PANEL + 260)
                    ui.resize(420 + BESIDE, 900)
                    ui.still()
                    name_menu("09l-code-worktrees-menu-420", PANEL + 72)
                    ui.resize(W, H)
                    ui.still()
                    ui.click_at(ui.size[0] - FILES, BAR_Y)
                    ui.still()
                    wrap_lines("09g-code-menu", "09h-code-lines-wrapped")

                    # 09b: Same file scrolled sideways to the right stop so the
                    #      final word of the longest line is visible whole.
                    scroll_horiz(PANEL + 600, H // 2, left=False, times=30)
                    ui.still()
                    ui.shot("09b-code-open-scrolled-right")
                    scroll_horiz(PANEL + 600, H // 2, left=True, times=30)
                    ui.still()

                    # 09e: A page down, where lines between two changes are
                    #      folded away.
                    ui.key("Page_Down")
                    ui.still()
                    ui.shot("09e-code-open-fold")

                    # 09c: The end of its changes, with the row that names the
                    #      next file. 09d: That file, after a click on the row.
                    ui.key("End")
                    ui.still()
                    ui.shot("09c-code-open-next-row")
                    if require_click(
                        "backpressure.rs",
                        "09d-code-open-next-file",
                        tries=8,
                        min_x=PANEL + 280,
                        min_y=80,
                    ):
                        ui.still()
                        ui.shot("09d-code-open-next-file")
                        # Back to the last change of the file before, and up.
                        ui.key("shift+F7")
                        ui.still()
                    ui.key("Home")

                    # 09m: The bar that finds text, at the second place. 09n: The
                    #      same in a narrow pane.
                    ui.key("ctrl+shift+f")
                    ui.command("xdotool", "type", "window")
                    ui.key("Return")
                    ui.still()
                    ui.shot("09m-code-find", rest=False)
                    ui.resize(420 + BESIDE, 900)
                    ui.still()
                    ui.shot("09n-code-find-420", rest=False)
                    ui.resize(W, H)
                    ui.key("Escape")
                    ui.still()

                # 10: All files with a deep file revealed (indent guides, folder
                #     change dots, M/A/D/R badges).
                if require_click(
                    "files",
                    "10-code-open-all-files",
                    tries=8,
                    min_x=PANEL,
                    max_x=PANEL + 280,
                    min_y=40,
                    max_y=140,
                ):
                    ui.still()
                    ui.shot("10-code-open-all-files")

                # 11: File that cannot be shown (binary -> "Not a text file").
                if require_click(
                    "Changed",
                    "11-code-open-unreadable-file",
                    tries=8,
                    min_x=PANEL,
                    max_x=PANEL + 280,
                    min_y=40,
                    max_y=140,
                ):
                    ui.still()
                    if require_click(
                        "binary.dat",
                        "11-code-open-unreadable-file",
                        tries=10,
                        min_x=PANEL,
                        max_x=PANEL + 280,
                        min_y=80,
                        max_y=H - 180,
                    ):
                        ui.still()
                        ui.shot("11-code-open-unreadable-file")

                # 12: Open repository in a pane ~900 px wide.
                if require_click(
                    "window.rs",
                    "12-code-open-900",
                    tries=10,
                    min_x=PANEL,
                    max_x=PANEL + 280,
                    min_y=80,
                    max_y=H - 180,
                ):
                    ui.resize(1196, 900)
                    ui.still()
                    ui.shot("12-code-open-900")
                    turn_files("12b-code-files-away-900")

                # 14: Prose, whose lines wrap: its changes, also in a pane of
                #     900 px and in a narrow one, where the files column is away
                #     (14d) or over the text (14g), then all of it with a
                #     selection over the end of a line. In a wide pane all of it
                #     fits, so the ends (14b and 14f) are taken in the narrowest.
                ui.resize(W, H)
                ui.still()
                prose = dict(
                    tries=10,
                    min_x=PANEL,
                    max_x=PANEL + 280,
                    min_y=80,
                    max_y=H - 180,
                )
                if require_click("passage.md", "14-code-prose-changed", **prose):
                    ui.still()
                    ui.shot("14-code-prose-changed")
                    # 14h: The menu, ticked, as these lines wrap by themselves.
                    ui.click_at(ui.size[0] - MORE, BAR_Y)
                    ui.still()
                    ui.shot("14h-code-prose-menu")
                    ui.key("Escape")
                    ui.resize(1196, 900)
                    ui.still()
                    ui.shot("14c-code-prose-900")
                    ui.resize(980, 820)
                    ui.still()
                    ui.shot("14d-code-prose-slim")
                    turn_files("14g-code-prose-files-over-slim")
                    name_menu("14i-code-worktrees-menu-slim", PANEL + 72)
                    name_menu("14j-code-changed-files-menu-slim", PANEL + 330)
                    ui.key("End")
                    ui.still()
                    ui.shot("14b-code-prose-changed-end")
                    ui.key("Home")
                    ui.resize(W, H)
                    ui.still()
                    if require_click(
                        "files",
                        "14e-code-prose-all-files",
                        tries=8,
                        min_x=PANEL,
                        max_x=PANEL + 280,
                        min_y=40,
                        max_y=140,
                    ):
                        ui.still()
                        # From the middle of the first paragraph into the list.
                        for step in (
                            ("mousemove", "--window", ui.id, str(PANEL + 700), "175"),
                            ("mousedown", "1"),
                            ("mousemove", "--window", ui.id, str(PANEL + 640), "240"),
                            ("mousemove", "--window", ui.id, str(PANEL + 600), "290"),
                            ("mouseup", "1"),
                        ):
                            ui.command("xdotool", *step)
                            time.sleep(0.2)
                        ui.still()
                        ui.shot("14e-code-prose-all-files")
                        ui.resize(980, 820)
                        ui.key("End")
                        ui.still()
                        ui.shot("14f-code-prose-all-files-end")
                        # The next pictures begin among the changes. A narrow
                        # pane has no column to say so in.
                        ui.resize(W, H)
                        ui.still()
                        require_click(
                            "Changed",
                            "14f-code-prose-all-files-end",
                            tries=8,
                            min_x=PANEL,
                            max_x=PANEL + 280,
                            min_y=40,
                            max_y=140,
                        )
                        ui.still()

                # Return to wide list via Escape.
                ui.resize(W, H)
                ui.key("Escape")
                ui.still()
            else:
                for skipped in (
                    "10-code-open-all-files",
                    "11-code-open-unreadable-file",
                    "12-code-open-900",
                    "14-code-prose-changed",
                ):
                    msg = f"{skipped}: skipped because harbor-router did not open"
                    print("MISSING SHOT:", msg)
                    missed.append(msg)

            # 13: 16 worktrees with the open one below the fifth (shard-08).
            if require_click(
                "lantern-index",
                "13-code-open-many-worktrees",
                tries=10,
                min_x=PANEL + 260,
                min_y=80,
            ):
                time.sleep(2.5)
                ui.still()
                require_click(
                    "ranker.rs",
                    "13-code-open-many-worktrees",
                    tries=8,
                    min_x=PANEL,
                    max_x=PANEL + 280,
                    min_y=80,
                    max_y=H - 180,
                )
                wt_part = dict(
                    min_x=PANEL,
                    max_x=PANEL + 280,
                    min_y=H - 220,
                    max_y=H - 28,
                )
                found_wt = None
                for _ in range(8):
                    found_wt = ui.find("shard-08", **wt_part)
                    if found_wt:
                        break
                    ui.scroll(PANEL + 110, H - 80, up=False, times=1)
                if found_wt:
                    ui.click_on(found_wt, settle=2.0)
                    ui.still()
                    ui.shot("13-code-open-many-worktrees")
                else:
                    seen_words = ", ".join(w["text"] for w in ui.words(**wt_part))
                    msg = (
                        "13-code-open-many-worktrees: could not find 'shard-08' "
                        f"(saw: {seen_words})"
                    )
                    print("MISSING SHOT:", msg)
                    ui.shot("13-missed")
                    missed.append(msg)
                ui.key("Escape")
                ui.still()

            # 14: Clean worktree (Changed dimmed, All files active, "Choose a file").
            if require_click(
                "cobalt-ledger",
                "14-code-open-clean",
                tries=10,
                min_x=PANEL + 260,
                min_y=80,
            ):
                time.sleep(2.5)
                ui.still()
                ui.shot("14-code-open-clean")

                # 14b: Markdown, with a paragraph longer than the pane is wide.
                if require_click(
                    "README.md",
                    "14b-code-open-markdown",
                    tries=8,
                    min_x=PANEL,
                    max_x=PANEL + 280,
                    min_y=80,
                    max_y=H - 180,
                ):
                    ui.still()
                    ui.shot("14b-code-open-markdown")
                ui.key("Escape")
                ui.still()

            # 15: The bar beside the files column in a pane of 900 px, with a
            #     branch of 100 letters.
            if require_click(
                "terracotta-cli",
                "15-code-long-branch-900",
                tries=10,
                min_x=PANEL + 260,
                min_y=80,
            ):
                ui.resize(900 + BESIDE, 900)
                ui.still()
                ui.shot("15-code-long-branch-900")
                ui.resize(W, H)
                ui.key("Escape")
                ui.still()

            # 07: Being changed with nothing (only clean repositories active).
            before = polls["n"]
            mode["agents"] = "clean"
            wait_for(lambda: polls["n"] > before, "clean agents poll", 30)
            time.sleep(3)
            if require_click(
                "changed",
                "07-code-being-changed-empty",
                tries=8,
                min_x=PANEL,
                max_x=PANEL + 260,
                min_y=80,
                max_y=280,
            ):
                time.sleep(2)
                ui.shot("07-code-being-changed-empty")
                ui.click(
                    "repositories",
                    tries=6,
                    min_x=PANEL,
                    max_x=PANEL + 260,
                    min_y=60,
                    max_y=260,
                )

            # 08: No repositories yet.
            before = polls["n"]
            mode["agents"] = "empty"
            wait_for(lambda: polls["n"] > before, "empty agents poll", 30)
            time.sleep(3)
            ui.still()
            ui.shot("08-code-no-repositories")
            if missed:
                raise RuntimeError("missed shots: " + "; ".join(missed))
            print("done")
    finally:
        (OUT / "requests.json").write_text(json.dumps(requests, indent=2))
        server.shutdown()
        server.server_close()
