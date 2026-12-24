# Agent Interface

Native desktop app in Rust reimplementing [tmux-workspaces](https://github.com/eandualem/tmux-workspaces). The Cargo package `agent-interface-app` builds `agent-interface-desktop`. Release archives are named `agent-interface-<target>.tar.gz` (the earlier name stays only in upstream attribution).

## Architecture & documentation

- Keep `ARCHITECTURE.md` accurate (crate boundaries, process/data ownership, technical tradeoffs).
- **Interface work follows `DESIGN.md`:** read its Principles before adding or changing any view, and keep the guide accurate in the same change.
- `docs/` holds user-facing documentation only; architecture, design internals, developer specs, and benchmark guides live at repository root.
- Keep development research, acceptance worklists, and run receipts in `.agent-interface/memory/`, never tracked.
- **Security threat model:** Read `SECURITY.md` (and Agent Interface Core's `contributing/security.md`) before implementing or reviewing access, execution-mode, revocation, or remote-join UX so intended defaults are separated from real defects.

## Product contract

- **Zero Python in app/packages:** The only Python is tooling under `scripts/`.
- **Native UI & rendering:** Navigation panel, menus, and settings are native UI with real icons. Terminal panes are drawn natively (never a web view). Targets: bulk output equal to Ghostty running tmux; typing latency and frame pacing equal to plain Ghostty. Measure every speed claim and record method + numbers.
- **Scope:** Documents are essential. The code view is a fast, light way to read code and ask agents about it, not an editor that competes with VS Code. Video is smooth MP4, which agents can produce, not a player for every format.
- **tmux-only process layer:** Client only—runs no daemon of its own.
- **Platforms & storage:** macOS first, Linux from the same code (Windows optional). App storage is `layouts.db` (schema v2) with its shell server and conflict rules. Integrates directly with Agent Interface Core for the agents roster while keeping core functionality useful without it.

## tmux isolation

Agents and the maintainer run on this machine's default tmux server.

- Every tmux command in tests, benchmarks, and spikes targets a private server: `-L` or `-S`, plus an existing private `TMUX_TMPDIR`, with `TMUX` unset (unsetting `TMUX` alone falls back to the default server).
- Never run `kill-server` against, or change options on, a server you did not create.
- Never attach tests to external sessions (attached clients, including control mode, affect window sizing). Any check against a live session must be read-only (`-f read-only,ignore-size`) and reported to the maintainer beforehand.

## Branches, verification & review waiver

- `develop` is the default and integration branch; `main` receives only maintainer-requested promotion PRs (merge commit). Use conventional commits (`feat:`, `fix:`, `docs:`, `chore:`) with a body explaining why.
- **While a change grows:** run formatting, Clippy and the tests of the parts it touches (`cargo nextest run -E 'test(/name/)'`), and look at a changed view with the pictures test (see [Contributing](CONTRIBUTING.md#look-at-a-view)).
- **Before it lands on `develop`:** one full pass on the merged result, on macOS and Linux: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo nextest run`. Changes that land together share that pass. A change in appearance alone needs a picture and focused checks. One to state, input, saved data, the terminal or platform code keeps the full tests and an independent review.
- **CodeRabbit bot-author waiver (owner decision, 25 Nov 2026):** In `eandualem/agent-interface` only, a PR opened by the project's GitHub App (`agent-interface-app[bot]`) that CodeRabbit skips as bot-authored needs no CodeRabbit review—completed independent review rounds serve as the review gate. Confirm CodeRabbit posted its bot-author skip notice (not an error, rate limit, or pending review), record the waiver in the delivery report (not public PR text), and address valid findings if CodeRabbit reviews anyway.
- Work at the depth the problem needs—progress matters more than token economy.

## Trying a feature in the installed app

When asked to test a branch in the installed app before merge, build and install directly over the installed app with no backup/restore copy (if dropped, reinstall `develop`).

## Build output discipline

Applies to the main checkout and every worktree/swarm checkout:

- **Keep one warm build per active checkout:** Never `cargo clean` an active checkout.
- **Run the full pass via `python3 scripts/sweep_target.py`:** Runs fmt/clippy/build, prunes unused Cargo artifacts (using Cargo's report, never mtime/atime) and `target/debug/incremental` >1 GB, then runs `cargo nextest run` (2-min per-test guard in `.config/nextest.toml`; pass extra test args after `--`). Give every worktree its own `target/`.
- **Size budget:** Keep total build output ≤ **5 GB per active checkout** on a workstation (check after every full pass and merge). A build host's limit is its own free disk.
- **Clean continuously:** Remove unused profiles/targets/caches (`.zig-cache`, packaging targets once installed, local `dist/` archives once superseded, local preview/app bundles you created). Remove merged/abandoned worktrees + their `target/` (after saving any uncommitted, untracked, or ignored files still needed) and review checkouts immediately once finished (never remove the main checkout). Never touch the installed app, anything you did not create, active builds, or pending release archives.
- Never store built binaries, app bundles, or build caches in `.agent-interface/memory/` (record commit, checksum, and short receipt instead).

## Dependencies, licences & boundaries

- **MIT licence.** Read GPL code (e.g., Zed's terminal crates) for ideas only—never copy. Record each dependency's licence and purpose in its PR and architecture guide; pin fast-moving deps to exact versions or commits.
- No API keys, spending, visibility changes, or publishing (crates.io, Homebrew, release binaries) without maintainer go-ahead.
- The repository is written for publication: code, docs, issues, PRs, commits, and comments read as if public. Never quote local notes or absolute local paths in tracked content.

## Local continuity

Read `.agent-interface/memory/SCRATCHPAD.md` and linked files at startup. In linked worktrees, resolve `.agent-interface/memory/` from `$(git rev-parse --path-format=absolute --git-common-dir)/..`.
