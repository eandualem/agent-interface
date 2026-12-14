# Agent Interface — project instructions

Applies to every agent and all work in this repository.

Agent Interface reimplements
[tmux-workspaces](https://github.com/eandualem/tmux-workspaces) in Rust as a
native desktop app. The binary and packages are named `agent-interface`.
The earlier name remains only in upstream attribution.

## Architecture and documentation

Keep `ARCHITECTURE.md` accurate for contributors: explain the current
crate boundaries, process and data ownership, and relevant technical tradeoffs.
`docs/` holds only user-facing documentation; architecture, design internals,
developer specs and benchmark guides live outside it, at the repository root.
Public documentation helps readers install, use, understand and contribute to
the app. Development research, acceptance worklists and historical run receipts
belong in the local memory directory described below.

- **Security threat model:** Read `SECURITY.md` (and Agent Backbone's `contributing/security.md`) before implementing or reviewing access, execution-mode, revocation, or remote-join UX so intended defaults are separated from real defects.

## Product contract

- The app and its packages contain and run no Python; the only Python is
  the tooling under `scripts/`.
- The earlier tool's layout and proportions were the reference for this
  app's window. The navigation panel, menus and settings are native UI with
  real icons; the terminals keep their terminal rendering.
- Terminal panes are drawn natively, never in a web view. Targets: bulk
  output equal to Ghostty running tmux; typing latency and frame pacing
  equal to plain Ghostty. Speed claims are measured, with the method and
  numbers recorded.
- tmux is the only process layer. The app is a client and runs no daemon of
  its own.
- macOS first, Linux from the same code. Windows is optional.
- The library is `layouts.db` (schema v2) with its shell server and
  established conflict rules: the app's own storage.
- The app works with Agent Backbone directly for the agents roster, and the
  core stays useful without it.

## tmux isolation

Agents and the maintainer's own sessions run on this machine's default tmux
server.

- Every tmux command in tests, benchmarks and spikes targets a private
  server: `-L` or `-S`, plus a private `TMUX_TMPDIR` that already exists,
  with `TMUX` unset. Unsetting `TMUX` alone falls back to the default server.
- Never run `kill-server` against, or change options on, a server you did
  not create.
- Tests never attach to sessions they did not create: an attached client,
  control mode included, takes part in window sizing. Use disposable fixture
  sessions on private servers. A check against a live session is read-only
  (`-f read-only,ignore-size`) and is reported to the maintainer before it
  runs.

## Models and swarms

- Implementation code is written by the repository's main agent, or by a
  swarm's one coder, which runs Claude Code with `claude-opus-5-5` at `high`
  effort. No one else writes implementation code.
- A swarm's coordinator runs Claude Code with `claude-opus-5-5` at `high`
  effort. It designs and directs the work; it writes no implementation code
  and never reviews.
- Reviews follow the shared review policy of the Agent Backbone environment
  this repository is developed in. It sets the rounds, their models and
  effort, and they are not repeated here. Every round runs in a fresh
  context, separate from the implementer's and from earlier rounds.
- Use Codex `gpt-6.2-astra` as much as the work needs for research, analysis,
  benchmarking and verification.
- Work at the depth the problem needs: progress matters more than token
  economy.

## Dependencies and licences

- The project is MIT. GPL code, such as Zed's terminal crates, may be read
  for ideas but never copied.
- Record each dependency's licence and purpose in its pull request and the
  architecture guide. Pin fast-moving dependencies to an exact version or commit.

## Boundaries

- No API keys, spending or publishing (crates.io, Homebrew, release
  binaries) without the maintainer's go-ahead. Swarms run on the existing
  subscriptions.
- Repository visibility and publication are the maintainer's decisions.
- The repository is private for now but written for publication: code,
  docs, issues, PRs, commits and comments read as if public. Never quote
  local notes or absolute local paths in tracked content.

## Branches

`develop` is the default and integration branch. Create topic branches from
`develop` and open pull requests into `develop`. `main` is released state:
it receives a promotion from `develop` only when the maintainer asks, as a
merge commit. Use conventional commits (`feat:`, `fix:`, `docs:`, `chore:`)
with a body saying why. Once the workspace exists, keep `cargo fmt --check`,
`cargo clippy --all-targets -- -D warnings` and `cargo nextest run` passing
before each commit.

CodeRabbit skips pull requests opened by the project's GitHub App
(`agentinterface-agents[bot]`) as bot-authored. The maintainer has waived
CodeRabbit review for those pull requests in this repository: the completed
independent review rounds are their review gate. Before relying on the
waiver, confirm CodeRabbit posted its bot-author skip notice, not an error,
a rate limit or a pending review. If CodeRabbit reviews one anyway, address
its valid findings.

## Trying a feature in the installed app

When the maintainer asks to try a feature before it merges, build its branch
and install that build over the installed app. Make no backup of the
installed app and plan no restore step: if the feature is dropped, build
`develop` and install it; if it is kept, the branch goes through review and
merges.

## Build output

Rust and Zig builds are large, and cargo keeps every superseded artifact in
`deps/` and every old session in `incremental/`, so a live `target/` grows
without limit unless it is swept. Keep build output small continuously,
without asking. These rules bind everyone working in this repository's
checkouts, swarm coordinators, coders and reviewers included, and every
swarm brief repeats them:

- Keep the most recent build of each active checkout warm, so the next build
  and test cycle does not start from scratch. Never `cargo clean` a checkout
  you are still working in.
- Sweep a live `target/` after every build and test cycle by running the
  cycle through `python3 scripts/sweep_target.py`. It runs the checks each
  commit needs (see Branches) and a build, deletes every artifact the
  cycle did not use, keeping exactly the most recent build, deletes
  `target/debug/incremental` once it passes 1 GB, then runs the tests with
  `cargo nextest run`, which stops a test after 2 minutes
  (`.config/nextest.toml`). It reads what the cycle used from
  cargo's own report, not from file access times, which macOS updates only
  after a write, and removes nothing while another build holds `target/`.
  Arguments after `--` go to `cargo nextest run`.
  A worktree that builds into another checkout's `target/` is not swept:
  give it its own.
- Remove build profiles, targets and caches not in use now, such as a
  packaging target once its build is installed, or `.zig-cache`.
- When a branch is merged or abandoned, remove its linked worktree and the
  `target/` inside it at once, after saving any uncommitted, untracked or
  ignored files that are still needed. The main checkout is never removed;
  switch it to another branch instead.
- Remove a review checkout as soon as its review finishes.
- Check by size, not only by free disk: after every build and every merge,
  measure the repository's total build output (main checkout, every
  worktree and every review checkout) and keep it within 5 GB for each
  active checkout. One warm build is 3 to 5 GB.
- Delete the app bundle copies and preview bundles you made yourself; the
  installed app needs no rollback copy. Delete archives you built locally
  in `dist/` once a newer build replaces them.
- Leave alone the installed app, anything you did not create, the output of
  a build that is still running, and release archives waiting to be
  published.
- Never store built binaries, app bundles, unpacked packages or build caches
  in the local memory directory. Record the commit, checksum and a short
  receipt instead; the build can be repeated or downloaded again.

## Local continuity

At startup read `.agent-interface/memory/SCRATCHPAD.md` and the files it links.
In a linked worktree, resolve `.agent-interface/memory/` from the parent of the
common Git directory. Memory is never tracked; the shared project-context policy
governs it.
