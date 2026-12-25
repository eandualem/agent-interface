<div align="center">

<img src="packaging/icon/agent-interface.svg" alt="" width="96">

# Agent Interface

**The native desktop for your agent team.**

Run Claude Code, Codex, OpenCode and Antigravity agents in real terminals, see at a glance
which one needs you, and read their answers and documents beside the work.

[![Release](https://img.shields.io/github/v/release/eandualem/agent-interface)](https://github.com/eandualem/agent-interface/releases)
[![CI](https://github.com/eandualem/agent-interface/actions/workflows/ci.yml/badge.svg?branch=develop)](https://github.com/eandualem/agent-interface/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

[Website](https://agentinterface.dev) · [Install](#install) · [User guide](docs/GUIDE.md) · [Architecture](ARCHITECTURE.md) · [Security](SECURITY.md) · [Contribute](CONTRIBUTING.md)

</div>

## One system for agent work

Agent Interface and Agent Interface Core
work together. Agent Interface Core turns agents across CLIs and projects into one team, with
names, safe messages, live state and continuity. Agent Interface is where you work
with that team.

- **Know who needs you.** Active agents show their state, such as working, idle
  or waiting on you. Click one to go to the tab that shows its session.
- **Real terminals.** Panes are drawn natively with GPUI and Ghostty's terminal
  core. tmux keeps every process running, and you can attach the sessions you
  already use.
- **The team beside the work.** Open Team, Activity, Usage, Skills, Policies,
  Access, Decisions, Responses, Plans, Interactions, Reviews and Notes from the
  status row as quick views lifted over your panes.
- **Documents and Sheets.** Open Documents and Sheets in panes beside your
  terminals, and reply to the author from the record you are reading.
- **Videos.** Look through the videos your agents made, and play them in a pane.
- **Workspaces that come back.** Tabs and split panes are saved in workspaces.
  Jump (⌘K, or Ctrl+Shift+K on Linux) finds tabs, panes, agents and commands.

Without Agent Interface Core, Agent Interface is still a native workspace for tmux.

```mermaid
flowchart LR
  you([You]) --> app[Agent Interface]
  app -- terminals --> tmux[tmux]
  app -- "team, answers, documents" --> core[Agent Interface Core]
  core -- "messages and state" --> agents["Agents: Claude Code, Codex, OpenCode, Antigravity"]
  tmux --- agents
```

## Install

You need macOS or Linux. On macOS the app brings its own tmux, and uses yours instead
if it is 3.4 or newer. On Linux, install tmux 3.4 or newer and the
[runtime libraries](docs/INSTALL.md#runtime-prerequisites) first.

**1. Install Agent Interface.** The installer downloads the compiled app from the
[latest release](https://github.com/eandualem/agent-interface/releases) and checks
its checksum. No Rust installation is required. It then installs Agent Interface Core
from its signed release, unless an earlier one is in the way or the release
can't be downloaded; see [connecting Agent Interface Core](docs/INSTALL.md#connect-agent-interface-core).

```sh
sh -c "$(curl -fsSL https://raw.githubusercontent.com/eandualem/agent-interface/main/install.sh || wget -nv -O- https://raw.githubusercontent.com/eandualem/agent-interface/main/install.sh)"
```

**2. Open Agent Interface.** Accept the
[Terms of Service](https://agentinterface.dev/terms/) and
[Privacy Policy](https://agentinterface.dev/privacy/) when it first opens. With
Agent Interface Core installed, native onboarding creates your first profile and
starts your first agent, its orchestrator (the agent's CLI may ask you to sign
in), or joins a profile you have on another machine. Without it, first run says so and **Continue with terminals** opens
a terminal.

The [installation guide](docs/INSTALL.md) covers package architectures, manual
downloads, Windows 11 / WSL setup, updates and removal.

## Get started

1. Press **⌘T** (Ctrl+Shift+T on Linux), then choose **terminal** or pick a
   running tmux session to attach it.
2. Split the pane with **⌘D**, or **⌘⇧D** to split below (Ctrl+Shift+D and
   Ctrl+Shift+E on Linux).
3. In a workspace with an Agent Interface Core profile (see
   [Connect Agent Interface Core](docs/INSTALL.md#connect-agent-interface-core)), open
   **documents**, **sheets**, an agent or (by typing `connections`)
   **all connections** from an empty pane, or click **Decisions**, **Responses**,
   **Plans** and the other quick views in the status row.
4. In a workspace with a profile, once an agent's session is in a tab, click the
   agent in the sidebar to go there.

The [user guide](docs/GUIDE.md) covers every view, shortcut and setting.

## Documentation

- [User guide](docs/GUIDE.md): workspaces, sessions, agent views, answers and documents, shortcuts and libraries.
- [Installation](docs/INSTALL.md): packages, prerequisites, Agent Interface Core connection, updates and removal.
- [Architecture](ARCHITECTURE.md): processes, crate boundaries, data flow and dependencies.
- [Security](SECURITY.md): the security model, how the app is tested, open security work and how to report a vulnerability.
- [Themes](docs/THEMES.md): the theme file format and design tokens.
- [Design](DESIGN.md): how the look is built, components and layout.
- [Benchmarks](BENCHMARKING.md): repeatable measurements on isolated tmux servers.
- [Contributing](CONTRIBUTING.md): building from source, tests and pull requests.

## Status

Agent Interface runs on macOS and Linux (X11, or XWayland on Wayland desktops). Windows 11 runs the
Linux package through WSL 2 with WSLg. Terminals and tmux sessions run on the
same computer as the app; agents on a profile's other machines open in native
panes too. Rich HTML Documents render on macOS and Linux, including Windows through WSLg.

Not yet implemented: terminal input methods and key-release events.

Agent Interface began as a Rust reimplementation of
[tmux-workspaces](https://github.com/eandualem/tmux-workspaces).

## Licence

MIT. See [LICENSE](LICENSE).

The Agent Interface Core protocol contracts and fixtures under `crates/roster` are copied from Agent Interface Core's `agent-interface-core-protocol` crate, MIT licensed, Copyright (c) 2026 the Agent Interface team.
