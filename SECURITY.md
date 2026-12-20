# Security

Agent Interface is a desktop client for your tmux sessions and
Agent Interface Core. It runs under
your account. This page describes its responsibilities, reporting process,
and known limits.

## Report a vulnerability

Report suspected security defects privately through the repository's
**Security → Report a vulnerability** form. Use a public issue for ordinary
bugs that do not expose sensitive information.

Include the app version (**Settings → General**, or `BUILD.json`), operating
system, tmux version, relevant configuration, and a minimal reproduction.
Describe what you expected, what happened, and the concrete impact on the
product: for example, incorrect terminal output, unintended input routing,
access to another account's data, or an added capability exceeding its intended
access. Use a supported setup and remove private data from examples. If you
cannot safely reproduce a suspected defect, report the evidence and uncertainty;
a complete exploit is not required.

Agent actions that Agent Interface Core or their CLI harness already permits are not
by themselves an Interface defect. Reports of defects in Interface's own
handling or capabilities are still welcome, including when an agent or terminal
output triggers them. Reports are handled in their private advisory thread.
Confirmed security fixes are included in a subsequent release, with credit
unless you request otherwise. Only the latest release receives security fixes.

## Responsibilities and boundaries

**Your agents are your tools.** How an agent is confined depends on its
execution mode:

- **Sandboxed:** Agent Interface Core enforces OS-level confinement to the agent's
  workspace and grants, and handles credential custody (see
  `assets/docs/security.md` and `contributing/security.md` in the Agent
  Interface Core repository). No agent—regardless of role or access level—has
  authority outside the profile's Dedicated Workspace Root; widening it or
  granting read access to any external host folder (including owner-approved
  **External, read-only** folders and `agents.toolchains`) is strictly
  root-owner-only.
- **Unsandboxed:** The native CLI harness (such as Claude Code, Codex, OpenCode
  or Antigravity) mediates local actions under your OS account through its own
  permission prompts—answered by you, or by a managing agent granted the
  **Unsandboxed prompts** capability (explicit delegated trust, not an OS
  boundary)—unless the profile's owner enables the unsandboxed **Skip prompts**
  switch (shown only on unsandboxed agents with an upfront warning, never on
  sandboxed agents and never assignable to an agent as a capability).

Interface itself does not provide a general containment boundary for an agent
running under your account. Other programs with the same account permissions
can access your files and tmux sessions directly.

**Interface owns the behavior it adds.** It must render terminal data
faithfully, route keyboard and paste input to the focused pane and pointer
input to the pane under the pointer (which keeps any mouse drag or pixel scroll
gesture it began), keep terminal data separate from control messages, and apply
the intended identity and access checks to its Agent Interface Core and document
capabilities. It opens no network listener and runs no daemon of its own.

| Capability | Current behavior |
| --- | --- |
| Terminal output | Printed bytes are parsed as terminal data. Output does not automatically open links, run commands in the app, or access the clipboard. An allocated operating system command (OSC) sequence is discarded at 1 MiB, matching tmux's default input limit, so an unfinished sequence cannot keep growing the parser's memory. This is terminal robustness, not an agent execution policy. |
| Paste and dropped files | Keyboard paste goes to the focused pane; dropped files hit-test the pointer, select that pane, and paste their paths, with bracketed paste when enabled. Multiline paste is refused when that mode cannot be verified; large text pastes and dropped notes stream in bounded chunks, with at most one paste over 4 MiB queued or in flight per view (using 1 of the 64 queue slots separately from the 8 MiB normal byte budget, plus a reserved mouse-release slot). For sandboxed and remote agents, explicit file drops and file or image pastes send copies of up to 32 MiB each through the owner’s profile socket. Only paths confirmed by Agent Interface Core are pasted. Dropping a note with images on an agent row or terminal uses local paths only for a verified local unsandboxed agent or an ordinary shell. Other destinations refuse the note. Watch-only panes send no files. These safeguards help prevent unintended input. |
| tmux | Commands target numeric pane and window IDs, with quoted shell arguments. Ordinary shells use a tmux socket in a private directory owned by your account. |
| Agent Interface Core | Requests use a Unix socket owned by your account, with a 0600 socket in a 0700 directory. Both ends check peer identity. There is no network fallback for these requests. This distinguishes accounts, not programs running as the same account. |
| HTML documents | The document view has no network access, navigation, downloads, new windows or file chooser. WebRTC is disabled. On Linux, clipboard access is disabled and WebKit's process sandbox must be active. The view refuses to open if these settings cannot be applied. These restrictions belong to the embedded document capability, not to your terminal sessions. |
| Links | Clicking an app-provided report or document link can open an `http` or `https` URL in your browser. |
| Setup | Setup installs only what you choose to install. For Git and tmux it runs Apple's command line tools installer or Homebrew on macOS, and on Linux the distribution's package manager behind the desktop's password prompt. For an agent tool it runs that tool's official installation script in a shell under your account. |

## Threat model

- **Agent confinement belongs to Agent Interface Core (sandboxed), while unsandboxed
  agents rely on native CLI permission prompts:** Agent Interface is a native
  desktop client for your tmux sessions and Agent Interface Core—it runs no daemon of
  its own and opens no network listener. When an agent runs **Sandboxed**,
  Agent Interface Core enforces OS confinement and credential custody, while
  Interface renders the `GrantStatus` badge Agent Interface Core returns (`Active in
  launch`, `Configured (next launch)`, `Path missing`, `Revocation pending`,
  `Active`, `Executable changed`, `Ready`, `Key not loaded`, `SSH agent unavailable`,
  `Client unsupported` or `Status unknown`) and warns that Docker daemon access can weaken or bypass OS
  confinement. When an agent runs **Unsandboxed**, the native CLI mediates
  local actions under your OS account; Interface renders Agent Interface Core's
  reported grant statuses—normally `Recorded only (unsandboxed)` for
  unsandboxed folder, file, Docker and SSH grants (with `Revocation pending`
  and `Path missing` taking precedence when applicable), while repository and
  browser grants report `Active in launch`.
- **Interface owns accurate access UX and fail-closed client behavior:**
  - *Access record and fail-closed display:* Interface displays each agent's
    single authoritative access record from Agent Interface Core (separating what
    the agent itself may reach from what it may do for others, **Manages**) and
    sends atomic per-capability and per-grant mutations rather than overwriting
    whole records (handling stale-revision refusals by showing what changed and
    refreshing without losing drafts). It fails closed across the whole access
    record when the record is incomplete, uses an unsupported schema version,
    has an unknown confinement mode, or omits a required capability key, and
    also marks targeted agents incomplete and read-only when an access-record
    read or access-record/bulk mutation returns an unreadable success reply or
    wrong-agent reply, when an access-record or bulk mutation returns an
    `outcome_unknown` or `internal` refusal, or when a bulk-edit reply omits a
    targeted agent (an HTTP refusal with an unreadable error body falls back to
    its HTTP status without marking the record incomplete).
    An unrecognized role, scope, repository reach, extra capability key, grant,
    folder entry, status, access level, or malformed GitHub identity locks only the affected
    control, row or section read-only while leaving the rest of a complete
    schema-2 record writable. A readable grant whose status is unknown keeps
    its level locked but can still be revoked, which only narrows access.
  - **Commands outside the sandbox.** An owner can authorize Core to run
    commands for an agent using the target machine's sign-ins. The agent
    receives the output. A tool can also execute code from an agent-writable
    folder. The card marks the agent's description of its task, sign-in and
    target as unverified. The decision covers the displayed commands and any
    standing scope you choose. A command set allows arbitrary arguments after
    each approved prefix. A tool approval covers the resolved executable.
    Both are specific to an agent, machine and working directory.
  - **Approval integrity.** Interface shows every command in order, with
    resolved paths, separate quoted arguments and visible escapes for control,
    directional formatting and zero-width characters. It also escapes
    right-to-left letters and Arabic numbers that can reorder arguments or
    path components on screen. Each approval button is grouped with its
    scope. Incomplete requests and unknown states offer no approval.
    The app never automatically resends an uncertain answer. Changing the
    executable requires a fresh request: Core refuses to approve the old one,
    which stays open with that message until it is denied or withdrawn.
    Stop and revocation target the command's process group. A child that left
    the group can survive. Pending stops and unknown outcomes remain explicit.
    Revoking command access leaves the agent running. A pending command
    revocation blocks guarded restarts.
  - **SSH sign-in.** Only the owner can grant one agent use of one loaded
    identity for a remote user and server keys. Core checks the binding
    between the sign-in and the server's key, which OpenSSH 8.9 and later
    send to the SSH agent (`session-bind@openssh.com`), before the key signs.
    The private key never enters the agent's sandbox. Host names and ports are
    connection details. Another server sharing a key can satisfy the same
    check. The agent gains the remote user's authority, including access
    to other systems and potentially control of Core on another profile
    machine. Interface requires separate confirmation of that risk and of
    unfamiliar server keys. It offers no override for changed keys.
    Interface shows escaped values and sends only the reviewed sign-in.
    It never runs SSH tools, reads SSH configuration or handles private keys,
    passphrases or key paths. Destinations, public keys and labels stay out
    of diagnostics, notifications and saved layouts. Core blocks new sign-ins
    on revoke. Existing connections may last until the agent stops. Restart
    choices remain available when every pending revocation is SSH and at
    least one such grant explains the pending state.
  - *Cleanup notices:* Interface shows the path and variable names Agent
    Interface Core reports for old secret storage left on disk, never a value,
    and neither opens nor deletes the file; dismissing a notice only hides it.
  - *Machine identity, mode switches and Skip prompts:* Interface displays the
    machine names or IDs Agent Interface Core reports, runs a preflight check before mode
    switches (showing incompatibility reasons, upfront native-session reset and
    **Skip prompts** clear notices, and warnings before confirmation), and
    enforces the unsandboxed-only **Skip prompts** placement and upfront
    warning described above while Agent Interface Core enforces owner-only authority.
  - *Machine join requests:* **Waiting on You** shows one-click **Approve** and
    **Deny** controls for profile join requests authorized by Agent Interface Core
    (displaying the asking machine's name, expiry time and `SHA256:`
    fingerprint to verify against the joining machine).
  - *Terminal input routing:* Keyboard and paste input go to the focused
    terminal pane. A mouse press goes to the pane under the pointer, and that
    pane keeps the drag motion and release of that gesture; hover motion and
    discrete wheel events go to the pane under the pointer, while a pixel
    (trackpad) scroll gesture stays with the pane where it began (events over
    another pane are dropped). Watch-only remote terminals allow local
    selection and scrolling without transmitting input, and Interface exposes
    no terminal-input API to agents.
  - *Drafts and credentials:* Failed Access form drafts stay intact with inline
    refusals, while masked GitHub token values and Core's own profile secrets
    are wiped once sent and never kept or shown back.
- **Intended by design, real security defects, and non-goals:** Security
  reviews of Agent Interface follow the same boundaries as
  `assets/docs/security.md` and `contributing/security.md` in the Agent
  Interface Core repository:
  - *Intended by design:* Running an agent **Unsandboxed** (by you, or by a
    manager you gave **Unsandbox agents**), allowing a manager you gave
    **Unsandboxed prompts** to answer an unsandboxed agent's prompts, setting
    an agent or profile to act on GitHub as **You** (using your `GITHUB_TOKEN`
    with its documented API scope caveats), and root-owner-only grants of
    owner-approved **External, read-only** folders outside the Dedicated
    Workspace Root (or `agents.toolchains`) are explicitly authorized
    behaviors, not Interface defects. See Agent Interface
    Core's security documentation for the defaults it owns (such as
    role defaults, delegation separated from personal access, and network
    reach).
  - *Real security defects in Interface:* Failing open on unknown, missing or
    malformed access schemas or replies; silently overwriting concurrent
    changes with stale writes; misleading grant status or revocation display
    (such as presenting a missing path as active, hiding `Revocation pending`,
    or presenting `Recorded only (unsandboxed)` grants as OS-enforced); or
    unintended terminal input routing or bypassing watch-only restrictions. See
    Agent Interface Core's security documentation for enforcement defects on its
    side (sandbox escape, silent fallback, self-modification, workspace-root
    escape or credential-custody leaks).
  - *Non-goals:* Interface is not a general-purpose secret vault or universal
    output/log redactor, and makes no OS-isolation promises for unsandboxed
    agents or other programs running under your OS account. See Agent Interface
    Core's security documentation for its non-goals.

## Optional diagnostics and functional data

In **Settings → General → Diagnostic logging**, **Off** disables diagnostic
records. **Warnings** is the quiet default; **Debug** explicitly enables lifecycle
detail, and **Trace** adds operation timings. The choice is saved and applies
without restarting. An Off launch creates no diagnostic log files. Switching Off
stops new records; records already queued may finish writing, and existing files
remain until you delete them.

Diagnostics are local, bounded to four 4 MiB files, and never uploaded
automatically. Instrumentation is designed around event metadata rather than
terminal contents, typed commands or request bodies. Detailed records can still
reveal identifiers, local paths, error context or workflow information. Choose
Debug or Trace only when that local retention is acceptable, inspect files before
sharing, and delete them when no longer needed. No AI or regular-expression
filter can guarantee that arbitrary diagnostic text is free of secrets; the app
does not promise universal secret scrubbing. See the
[logging guide](docs/GUIDE.md#find-work-and-change-appearance) for file locations.

Command arguments can contain sensitive information. They appear on request
cards and in run history. Interface keeps them out of diagnostic records,
errors, notifications, window titles and saved layouts. Neither Interface
nor Core retains command output in this history.

Off controls optional diagnostics, not the data needed to perform the work:
saved layouts and settings, setup requests and resumable progress, terminal
history held by tmux, and data retained by Agent Interface Core or your agent harness remain
subject to their own lifecycle. User-visible operation errors also remain
available when diagnostics are off.

## Distribution limits

The installer checks downloads against their published SHA-256 checksums. Both
come from the same GitHub release, so checksums detect corruption but do not by
themselves establish who built an archive. Build provenance verification is
described below. The macOS app is ad-hoc signed and is not notarized by Apple.

## Verify a download

Release archives uploaded and attested by the GitHub Actions package workflow
carry a signed build provenance attestation. It records which workflow, commit
and repository produced the archive. With the [GitHub CLI](https://cli.github.com) installed, check an
archive against the commit its release tag points to (replace `vX.Y.Z` with
the release you downloaded):

```sh
commit=$(gh api repos/eandualem/agent-interface/commits/vX.Y.Z --jq .sha) &&
gh attestation verify agent-interface-aarch64-apple-darwin.tar.gz \
  --repo eandualem/agent-interface \
  --signer-workflow eandualem/agent-interface/.github/workflows/packages.yml \
  --source-digest "${commit:?release commit not found}"
```

Checking the commit matters: it rejects an archive the same workflow built
from any other commit.

Archives from releases before attestations were added (0.2.6 and earlier)
have checksums only.

## How the app is tested and reviewed

Every change goes through the same checks before it reaches a release:

- **Continuous integration** on macOS and Linux runs formatting, strict lint
  checks with warnings treated as errors, and the full test suite. The suite
  includes regression tests for protections above, such as refusing multiline
  paste without bracketed paste and the 1 MiB limit on stored OSC sequences.
- **Dependency audit:** [`cargo deny`](https://github.com/EmbarkStudios/cargo-deny)
  checks every Rust dependency against the RustSec advisory database, and
  checks licences and download sources. Any known vulnerability fails the
  build. The only accepted advisories are notices that a few dependencies
  are no longer maintained, with no known vulnerability; each is
  listed with its reason in [`deny.toml`](deny.toml). One GLib bug
  (RUSTSEC-2024-0429) is fixed by a local patch, described in the
  [architecture guide](ARCHITECTURE.md#dependencies-and-licences).
- **Pinned build inputs:** Rust dependencies are locked, fast-moving ones to
  exact versions. The terminal engine is pinned to a reviewed commit with a
  checksummed patch. Every GitHub Action is pinned to a full commit SHA, and
  workflows have read-only access unless a step needs more.
- **Independent review:** each change is reviewed by a second AI model in a
  separate, read-only context, and pull requests also get an automated
  CodeRabbit review. Valid findings are fixed before merging.

Security reviews so far:

- **October 2026, reported findings:** 14 findings from an automated security
  scan were checked and fixed in
  [#116](https://github.com/eandualem/agent-interface/pull/116).
- **October 2026, trust boundary review**
  ([#88](https://github.com/eandualem/agent-interface/issues/88)): a source
  review of tmux command construction, terminal output, clipboard and links,
  saved layouts and file paths, Agent Interface Core data, and installation. It found no
  problem in command construction, quoting, storage, credentials or the
  installer. It confirmed that an unfinished OSC sequence the terminal stores
  could hold unbounded memory, now fixed with the 1 MiB limit. It also confirmed
  that captured pane text could be mistaken for tmux control replies; the
  capture-buffer transport described below fixes that path.

Not done yet: there is no fuzz testing and no third-party audit.

## Captured text and tmux control replies

A pane's captured text can contain lines that resemble tmux control messages.
Sending it unchanged in the control reply stream allowed a matching reply marker
to end a capture early; subsequent text could corrupt the displayed state or
disconnect the window. This is a terminal data/control framing defect.

Initial snapshots and recovery now capture into uniquely named buffers and read
them through separate tmux clients, using byte counts rather than markers in the
text. Cleanup deletes only buffers created for that capture. Captured text stays
text; it is not interpreted as a control notification.

Terminal sessions require tmux 3.4 or newer for both the executable and the
running server. That is the minimum version whose ordinary paste ignores named
capture buffers. The app rejects older servers before capture or input, leaving
their sessions running. Use the [latest stable tmux release](https://github.com/tmux/tmux/releases/latest).
There is no older-version fallback that places captures back in the reply stream.

This page is updated when a review finishes or a security fix is released.
